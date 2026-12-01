"""Scores one NR configuration: runs nr_bench, then measures every mixture
(PESQ, STOI, composite, speech kept, background in pauses and after the
over) and the real recordings (noise: attenuation and musical noise)."""
import sys, os, json, subprocess, shutil, tempfile
import numpy as np
from multiprocessing import Pool
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import metrics as M

FS = 48000
HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.abspath(os.path.join(HERE, '..', '..'))
# Work directory: mixtures (from gen_mix.py), outputs and results.
WORK = os.environ.get('S73_BENCH_WORK', os.path.join(HERE, 'work'))
MIX = os.path.join(WORK, 'mix')
# The real recordings, mono 48 kHz f32le: noise.f32 (band noise only),
# strong.f32 and weak.f32 (see README.md).
REC = os.environ['S73_RECORDINGS']
BENCH = os.environ.get('S73_BENCH', os.path.join(REPO, 'target', 'release', 'examples', 'nr_bench'))
RESULTS = os.path.join(WORK, 'results.jsonl')
# A stretch of strong.f32 with no one talking while the rig's AGC recovers
# (seconds); set for your own recording.
GAP = [float(v) for v in os.environ.get('S73_STRONG_GAP', '9.2,16.4,11.2').split(',')]

def rd(p):
    return np.fromfile(p, dtype='<f4').astype(np.float64)

def db(x):
    return 10 * np.log10(x + 1e-20)

def score_mix(args):
    item, outdir = args
    name = item['name']
    ref = rd(os.path.join(MIX, f'{name}_refbp.f32'))
    mix = rd(os.path.join(MIX, f'{name}_mix.f32'))
    out = rd(os.path.join(outdir, f'{name}.f32'))
    n = min(len(ref), len(out))
    s0 = int(item['pre'] * FS)
    se = int(item['speech_end'] * FS)
    r8 = M.to8k(ref[s0:se]); o8 = M.to8k(out[s0:se])
    res = dict(name=name, set=item['set'], snr=item['snr'])
    res.update({k: float(v) for k, v in M.composite(r8, o8).items()})
    res['stoi'] = float(M.stoi8(r8, o8))
    # speech kept: loudest third of 20 ms reference frames
    fr = 960
    m = (se - s0) // fr
    er = (ref[s0:s0 + m * fr].reshape(m, fr) ** 2).sum(1)
    eo = (out[s0:s0 + m * fr].reshape(m, fr) ** 2).sum(1)
    em = (mix[s0:s0 + m * fr].reshape(m, fr) ** 2).sum(1)
    top = np.argsort(-er)[:m // 3]
    res['speech_kept_db'] = float(np.median(db(eo[top]) - db(er[top])))
    # background in pauses between words: frames with no reference speech
    quiet = er < er.max() * 1e-5
    res['pause_drop_db'] = float(db(em[quiet].sum()) - db(eo[quiet].sum())) if quiet.sum() > 5 else float('nan')
    # after the over: AGC recovering, 0.3 s after speech to the end
    t0 = se + int(0.3 * FS); t1 = n - FS // 2
    k = (t1 - t0) // 2400
    ti = (mix[t0:t0 + k * 2400].reshape(k, 2400) ** 2).mean(1)
    to = (out[t0:t0 + k * 2400].reshape(k, 2400) ** 2).mean(1)
    res['tail_drop_db'] = float(db(ti.sum()) - db(to.sum()))
    res['tail_wobble_db'] = float(np.std(db(to)))
    res['tail_kurt'] = M.kurtosis_ratio(mix[t0:t1], out[t0:t1])
    return res

def score_noise(outdir):
    x = rd(os.path.join(MIX, 'noise.f32.in')); y = rd(os.path.join(outdir, 'noise.f32'))
    s = 3 * FS; e = len(x) - FS
    att = db((x[s:e] ** 2).sum()) - db((y[s:e] ** 2).sum())
    kr = M.kurtosis_ratio(x[s:e], y[s:e])
    # strong.wav, 9.2-16.4 s: no one talking, AGC recovering
    xs = rd(os.path.join(MIX, 'strong.f32.in')); ys = rd(os.path.join(outdir, 'strong.f32'))
    a, b = int(GAP[0] * FS), int(GAP[1] * FS)
    att_s = db((xs[a:b] ** 2).sum()) - db((ys[a:b] ** 2).sum())
    kr_s = M.kurtosis_ratio(xs[a:b], ys[a:b])
    a2 = int(GAP[2] * FS)
    kr_s2 = M.kurtosis_ratio(xs[a2:b], ys[a2:b])
    return dict(noise_drop_db=float(att), noise_kurt=kr, strong_gap_drop_db=float(att_s), strong_gap_kurt=kr_s,
                gap2_kurt=kr_s2)

def main():
    label, spec = sys.argv[1], sys.argv[2]
    keep = len(sys.argv) > 3 and sys.argv[3] == 'keep'
    os.makedirs(os.path.join(WORK, 'tmp'), exist_ok=True)
    outdir = os.path.join(WORK, 'out', label) if keep else tempfile.mkdtemp(dir=os.path.join(WORK, 'tmp'))
    os.makedirs(outdir, exist_ok=True)
    subprocess.run([BENCH, MIX, outdir, spec, f'{REC}/noise.f32', f'{REC}/strong.f32', f'{REC}/weak.f32'], check=True)
    index = json.load(open(os.path.join(MIX, 'index.json')))
    with Pool(4) as p:
        rows = p.map(score_mix, [(it, outdir) for it in index])
    agg = {'label': label, 'spec': json.loads(spec)}
    keys = ['pesq', 'stoi', 'csig', 'cbak', 'covl', 'segsnr', 'llr', 'wss', 'speech_kept_db', 'pause_drop_db',
            'tail_drop_db', 'tail_wobble_db', 'tail_kurt']
    for st in ['tune', 'valid']:
        sub = [r for r in rows if r['set'] == st]
        agg[st] = {k: float(np.nanmean([r[k] for r in sub])) for k in keys}
        agg[st + '_by_snr'] = {str(snr): {k: float(np.nanmean([r[k] for r in sub if r['snr'] == snr])) for k in
                               ['pesq', 'stoi', 'covl', 'cbak', 'csig']} for snr in sorted({r['snr'] for r in sub})}
    agg.update(score_noise(outdir))
    agg['rows'] = rows
    with open(RESULTS, 'a') as f:
        f.write(json.dumps(agg) + '\n')
    t, v = agg['tune'], agg['valid']
    print(f"{label:<28} T: PESQ {t['pesq']:.3f} STOI {t['stoi']:.3f} CSIG {t['csig']:.2f} CBAK {t['cbak']:.2f} "
          f"COVL {t['covl']:.2f} kept {t['speech_kept_db']:+.1f} pause {t['pause_drop_db']:.1f} tail {t['tail_drop_db']:.1f}/{t['tail_wobble_db']:.1f} | "
          f"V: PESQ {v['pesq']:.3f} STOI {v['stoi']:.3f} COVL {v['covl']:.2f} CBAK {v['cbak']:.2f} | "
          f"noise {agg['noise_drop_db']:.1f} dB kurt {agg['noise_kurt']:.2f} | gap {agg['strong_gap_drop_db']:.1f} kurt {agg['strong_gap_kurt']:.2f}/{agg['gap2_kurt']:.2f} tailK {t['tail_kurt']:.2f}",
          flush=True)
    if not keep:
        shutil.rmtree(outdir)

if __name__ == '__main__':
    main()
