"""Table of scored configurations (latest score per label)."""
import sys, json
rows = {}
for l in open(sys.argv[1]):
    r = json.loads(l)
    rows[r['label']] = r
pref = sys.argv[2] if len(sys.argv) > 2 else ''
sel = [r for k, r in rows.items() if k.startswith(pref)]
def g(r, k):
    return (r['tune'][k] + r['valid'][k]) / 2
def mn(r):
    v = [r.get('noise_kurt'), r.get('gap2_kurt'), r['tune'].get('tail_kurt')]
    v = [x for x in v if x is not None]
    return sum(v) / len(v)
sel.sort(key=lambda r: -g(r, 'covl'))
print(f"{'label':<30} {'PESQ':>5} {'STOI':>5} {'CSIG':>5} {'CBAK':>5} {'COVL':>5} {'kept':>5} {'pause':>5} {'noise':>5} {'musN':>5} {'nK':>5} {'g2K':>5} {'tK':>5} {'wob':>4}")
for r in sel:
    print(f"{r['label']:<30} {g(r,'pesq'):5.3f} {g(r,'stoi'):5.3f} {g(r,'csig'):5.2f} {g(r,'cbak'):5.2f} {g(r,'covl'):5.3f} "
          f"{g(r,'speech_kept_db'):+5.1f} {g(r,'pause_drop_db'):5.1f} {r['noise_drop_db']:5.1f} {mn(r):5.2f} {r['noise_kurt']:5.2f} "
          f"{r.get('gap2_kurt', float('nan')):5.2f} {r['tune'].get('tail_kurt', float('nan')):5.2f} {g(r,'tail_wobble_db'):4.1f}")
