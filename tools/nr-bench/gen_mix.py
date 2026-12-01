"""Builds the NR test mixtures: clean speech shaped by the rig's passband
(estimated from the real 80 m noise), mixed with that real noise at set
SNRs, then through a hang AGC like the TS-480's (measured from Strong.wav).
Writes <out>/<name>_mix.f32 (what the DigiRig would deliver), <name>_ref.f32
(the clean speech after the same AGC gain: the ideal output), and a JSON
index with the speech/tail regions."""
import sys, os, json, glob, subprocess
import numpy as np
from scipy.signal import resample_poly, welch

FS = 48000
rng = np.random.default_rng(73)
noise_path, corpus, out = sys.argv[1], sys.argv[2], sys.argv[3]
os.makedirs(out, exist_ok=True)
noise = np.fromfile(noise_path, dtype='<f4').astype(np.float64)

# ---- rig passband from the noise spectrum (hum lines removed) ----
f, P = welch(noise, FS, nperseg=8192)
from scipy.ndimage import median_filter
Ps = median_filter(P, size=31, mode='nearest')
H = np.sqrt(Ps / Ps[(f > 500) & (f < 2000)].mean())
H = np.clip(H, 0, None)
np.save(os.path.join(out, 'rig_H.npy'), np.vstack([f, H]))

def rig_filter(x):
    n = 1 << int(np.ceil(np.log2(len(x) + 8192)))
    X = np.fft.rfft(x, n)
    fr = np.fft.rfftfreq(n, 1 / FS)
    X *= np.interp(fr, f, H)
    return np.fft.irfft(X, n)[:len(x)]

def load(path):
    d = subprocess.run(['ffmpeg', '-loglevel', 'error', '-i', path, '-f', 'f32le', '-ac', '1', '-ar', '16000', '-'],
                       capture_output=True, check=True).stdout
    return np.frombuffer(d, dtype='<f4').astype(np.float64)

def active_power(x):
    fr = int(0.02 * FS); m = len(x) // fr
    e = (x[:m * fr].reshape(m, fr) ** 2).mean(1)
    edb = 10 * np.log10(e + 1e-20)
    act = edb > edb.max() - 30
    return e[act].mean(), act

def hang_agc(x):
    """Peak follower in dB: 2 ms attack, 1 s hang, then 4 dB/s recovery.
    Gain is 0 dB for the noise alone and turns down for anything louder."""
    blk = 48  # 1 ms
    m = len(x) // blk
    pk = 20 * np.log10(np.abs(x[:m * blk]).reshape(m, blk).max(1) + 1e-12)
    thr = np.percentile(20 * np.log10(np.abs(noise[:len(noise) // blk * blk]).reshape(-1, blk).max(1) + 1e-12), 99) + 1.0
    env = thr; hang = 0; g = np.zeros(m)
    for i in range(m):
        if pk[i] > env:
            env = env + (pk[i] - env) * (1 - np.exp(-1 / 2.0)); hang = 1000
        elif hang > 0:
            hang -= 1
        else:
            env = max(thr, env - 4.0 / 1000)
        g[i] = min(0.0, thr - env)
    gs = np.repeat(10 ** (g / 20), blk)
    gs = np.concatenate([gs, np.full(len(x) - len(gs), gs[-1])])
    return gs

def build(name, utts, snr_db, seed):
    r = np.random.default_rng(seed)
    pre, tail = 5.0, 4.0
    parts = [np.zeros(int(pre * FS))]
    regions = []
    t = pre
    for u in utts:
        s = resample_poly(load(u), 3, 1)
        # trim leading/trailing silence of the corpus file
        e = np.abs(s); thr = e.max() * 0.01
        idx = np.where(e > thr)[0]
        s = s[max(0, idx[0] - 2400): idx[-1] + 2400]
        regions.append([t, t + len(s) / FS])
        parts.append(s); t += len(s) / FS
        gap = r.uniform(0.3, 1.0)
        parts.append(np.zeros(int(gap * FS))); t += gap
    parts.append(np.zeros(int(tail * FS)))
    clean = rig_filter(np.concatenate(parts))
    n = len(clean)
    off = r.integers(0, len(noise))
    nz = np.roll(noise, -off)
    nz = np.tile(nz, int(np.ceil(n / len(nz))))[:n]
    ps, _ = active_power(clean)
    pn = (nz ** 2).mean()
    k = np.sqrt(pn / ps * 10 ** (snr_db / 10))
    clean *= k
    mix = clean + nz
    g = hang_agc(mix)
    mix_out = mix * g; ref = clean * g
    peak = np.abs(mix_out).max()
    if peak > 0.99:
        mix_out *= 0.99 / peak; ref *= 0.99 / peak
    mix_out.astype('<f4').tofile(os.path.join(out, f'{name}_mix.f32'))
    ref.astype('<f4').tofile(os.path.join(out, f'{name}_ref.f32'))
    return {'name': name, 'snr': snr_db, 'n': n, 'pre': pre, 'speech_end': t, 'regions': regions,
            'agc_min_db': float(20 * np.log10(g.min()))}

sets = {}
arctic = {sp: sorted(glob.glob(f'{corpus}/{sp}/cmu_us_{sp}_arctic/wav/*.wav')) for sp in ['slt', 'bdl']}
libri_spk = sorted(glob.glob(f'{corpus}/libri/LibriSpeech/dev-clean-2/*'))
index = []
def pick(files, seconds, r):
    out, tot = [], 0.0
    order = r.permutation(len(files))
    for i in order:
        out.append(files[i]); tot += 3.2
        if tot >= seconds: break
    return out
for sp in ['slt', 'bdl']:
    utts = pick(arctic[sp], 22, rng)
    for snr in [0, 5, 10, 15]:
        index.append(dict(build(f'T_{sp}_{snr:02d}', utts, snr, 100 + snr), set='tune'))
# validation: four LibriSpeech speakers
vr = np.random.default_rng(7)
for spk in [libri_spk[i] for i in vr.choice(len(libri_spk), 4, replace=False)]:
    files = sorted(glob.glob(f'{spk}/*/*.flac'))
    utts = pick(files, 18, vr)[:3]
    sid = os.path.basename(spk)
    for snr in [0, 5, 10, 15]:
        index.append(dict(build(f'V_{sid}_{snr:02d}', utts, snr, 200 + snr), set='valid'))
json.dump(index, open(os.path.join(out, 'index.json'), 'w'), indent=1)
for it in index:
    print(it['name'], f"{it['n']/FS:.1f} s", f"speech to {it['speech_end']:.1f} s", f"AGC min {it['agc_min_db']:.1f} dB")
