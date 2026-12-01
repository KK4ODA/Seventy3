"""Converts the bench's mixtures (gen_mix.py output: raw f32 files and its
index) into a `seventy3.mix` set that `s73 eval` and `s73 optimise` read:
float WAVs and index.json. The reference is the band-passed one the bench
scored against; the tuning set (T_) and validation set (V_) keep their
splits, and each speaker is a session.

    python3 tools/nr-bench/export_mix.py $S73_BENCH_WORK/mix out/benchmix
"""
import json, os, sys, wave
import numpy as np

src, dst = sys.argv[1], sys.argv[2]
os.makedirs(dst, exist_ok=True)

def write(path, x):
    x = np.asarray(x, dtype='<f4')
    with open(path, 'wb') as f:
        data = x.tobytes()
        # WAVE_FORMAT_IEEE_FLOAT, mono, 48 kHz, 32-bit
        f.write(b'RIFF' + (36 + len(data)).to_bytes(4, 'little') + b'WAVE')
        f.write(b'fmt ' + (16).to_bytes(4, 'little') + (3).to_bytes(2, 'little') + (1).to_bytes(2, 'little'))
        f.write((48000).to_bytes(4, 'little') + (48000 * 4).to_bytes(4, 'little') + (4).to_bytes(2, 'little') + (32).to_bytes(2, 'little'))
        f.write(b'data' + len(data).to_bytes(4, 'little') + data)

items = []
for it in json.load(open(os.path.join(src, 'index.json'))):
    name = it['name']
    mix = np.fromfile(os.path.join(src, f'{name}_mix.f32'), dtype='<f4')
    ref = np.fromfile(os.path.join(src, f'{name}_refbp.f32'), dtype='<f4')
    write(os.path.join(dst, f'{name}_mix.wav'), mix)
    write(os.path.join(dst, f'{name}_ref.wav'), ref)
    items.append({'name': name, 'mix': f'{name}_mix.wav', 'reference': f'{name}_ref.wav', 'snr_db': it['snr'],
                  'session': name.rsplit('_', 1)[0], 'split': 'train' if it['set'] == 'tune' else 'validation',
                  'speech_start_s': it['pre'], 'speech_end_s': it['speech_end']})
json.dump({'format': 'seventy3.mix', 'format_version': 1, 'notes': 'The 0.2.5 NR bench (tools/nr-bench)',
           'items': items}, open(os.path.join(dst, 'index.json'), 'w'), indent=1)
print(f'{len(items)} items')
