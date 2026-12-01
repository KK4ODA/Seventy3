"""Objective speech-enhancement measures, at 8 kHz (narrowband, as SSB).

PESQ (ITU-T P.862 narrowband, via the `pesq` package), STOI (`pystoi`),
and Hu & Loizou's composite measures (2008): CSIG (signal distortion),
CBAK (background intrusiveness), COVL (overall), built from PESQ, LLR, WSS
and segmental SNR as in their composite.m."""
import numpy as np
from scipy.signal import resample_poly
from scipy.linalg import solve_toeplitz
from pesq import pesq as _pesq
from pystoi import stoi as _stoi

FS = 8000

def to8k(x48):
    return resample_poly(x48, 1, 6)

def _frames(x, win, hop):
    n = (len(x) - win) // hop + 1
    idx = np.arange(win)[None, :] + hop * np.arange(n)[:, None]
    return x[idx]

def _window(win):
    return 0.5 * (1 - np.cos(2 * np.pi * np.arange(1, win + 1) / (win + 1)))

def seg_snr(clean, proc):
    win = round(0.03 * FS); hop = win // 4
    c = _frames(clean, win, hop) * _window(win); p = _frames(proc, win, hop) * _window(win)
    se = (c ** 2).sum(1); ne = ((c - p) ** 2).sum(1)
    s = 10 * np.log10(se / (ne + np.finfo(float).eps) + np.finfo(float).eps)
    return np.clip(s, -10, 35).mean()

def _lpc(frame, P):
    r = np.array([np.dot(frame[:len(frame) - k], frame[k:]) for k in range(P + 1)])
    if r[0] <= 0:
        return r, np.r_[1.0, np.zeros(P)]
    # Levinson via scipy (solve R a = r[1:])
    a = solve_toeplitz((r[:P], r[:P]), r[1:P + 1])
    return r, np.r_[1.0, -a]

def llr(clean, proc):
    win = round(0.03 * FS); hop = win // 4; P = 10
    c = _frames(clean, win, hop) * _window(win); p = _frames(proc, win, hop) * _window(win)
    d = np.empty(len(c))
    for i in range(len(c)):
        rc, ac = _lpc(c[i], P); _, ap = _lpc(p[i], P)
        from scipy.linalg import toeplitz
        R = toeplitz(rc)
        num = ap @ R @ ap; den = ac @ R @ ac
        d[i] = np.log(max(num, 1e-30) / max(den, 1e-30)) if den > 0 else 0.0
    d = np.clip(np.nan_to_num(d, nan=2.0, posinf=2.0, neginf=0.0), 0, 2)
    d.sort()
    return d[:round(len(d) * 0.95)].mean()

_CF = np.array([50.0, 120, 190, 260, 330, 400, 470, 540, 617.372, 703.378, 798.717, 904.128, 1020.38, 1148.30,
                1288.72, 1442.54, 1610.70, 1794.16, 1993.93, 2211.08, 2446.71, 2701.97, 2978.04, 3276.17, 3597.63])
_BW = np.array([70.0, 70, 70, 70, 70, 70, 70, 77.3724, 86.0056, 95.3398, 105.411, 116.256, 127.914, 140.423, 153.823,
                168.154, 183.457, 199.776, 217.153, 235.631, 255.255, 276.072, 298.126, 321.465, 346.136])

def wss(clean, proc):
    win = round(0.03 * FS); hop = win // 4
    nfft = 1 << int(np.ceil(np.log2(2 * win))); half = nfft // 2
    maxf = FS / 2; K = 25; Kmax, Klocmax = 20.0, 1.0
    min_factor = np.exp(-30.0 / (2.0 * 2.303))
    j = np.arange(half)
    filt = np.empty((K, half))
    for i in range(K):
        f0 = np.floor(_CF[i] / maxf * half); bw = _BW[i] / maxf * half
        nf = np.log(_BW[0]) - np.log(_BW[i])
        filt[i] = np.exp(-11 * ((j - f0) / bw) ** 2 + nf)
        filt[i] *= filt[i] > min_factor
    w = _window(win)
    c = _frames(clean, win, hop) * w; p = _frames(proc, win, hop) * w
    Cs = np.abs(np.fft.fft(c, nfft, axis=1)[:, :half]) ** 2
    Ps = np.abs(np.fft.fft(p, nfft, axis=1)[:, :half]) ** 2
    Ce = 10 * np.log10(np.maximum(Cs @ filt.T, 1e-10)); Pe = 10 * np.log10(np.maximum(Ps @ filt.T, 1e-10))
    out = np.empty(len(Ce))
    for t in range(len(Ce)):
        def locpk(E):
            s = E[1:] - E[:-1]; lp = np.empty(K - 1)
            for i in range(K - 1):
                if s[i] > 0:
                    n = i
                    while n < K - 1 and s[n] > 0: n += 1
                    lp[i] = E[n - 1]  # as composite.m
                else:
                    n = i
                    while n >= 0 and s[n] <= 0: n -= 1
                    lp[i] = E[n + 1]
            return s, lp
        cs, clp = locpk(Ce[t]); ps, plp = locpk(Pe[t])
        Wc = Kmax / (Kmax + Ce[t].max() - Ce[t][:-1]) * Klocmax / (Klocmax + clp - Ce[t][:-1])
        Wp = Kmax / (Kmax + Pe[t].max() - Pe[t][:-1]) * Klocmax / (Klocmax + plp - Pe[t][:-1])
        W = (Wc + Wp) / 2
        out[t] = (W * (cs - ps) ** 2).sum() / W.sum()
    out.sort()
    return out[:round(len(out) * 0.95)].mean()

def composite(clean8, proc8):
    pq = _pesq(FS, clean8, proc8, 'nb')
    L = llr(clean8, proc8); Wv = wss(clean8, proc8); S = seg_snr(clean8, proc8)
    csig = np.clip(3.093 - 1.029 * L + 0.603 * pq - 0.009 * Wv, 1, 5)
    cbak = np.clip(1.634 + 0.478 * pq - 0.007 * Wv + 0.063 * S, 1, 5)
    covl = np.clip(1.594 + 0.805 * pq - 0.512 * L - 0.007 * Wv, 1, 5)
    return dict(pesq=pq, llr=L, wss=Wv, segsnr=S, csig=csig, cbak=cbak, covl=covl)

def stoi8(clean8, proc8):
    return _stoi(clean8, proc8, FS, extended=False)

def kurtosis_ratio(noise_in48, out48, lo=300.0, hi=2600.0):
    """Log kurtosis ratio of the power-spectral components (Uemura et al.):
    0 for no change, larger for more musical noise. Each bin is normalised
    by its mean power first."""
    def kurt(x):
        n = 1024; hop = 512; w = np.hanning(n)
        F = np.abs(np.fft.rfft(_frames(x, n, hop) * w, axis=1)) ** 2
        f = np.fft.rfftfreq(n, 1 / 48000); m = (f >= lo) & (f <= hi)
        P = F[:, m]; P = P / (P.mean(0, keepdims=True) + 1e-30)
        v = P.ravel(); mu = v.mean()
        return ((v - mu) ** 4).mean() / (((v - mu) ** 2).mean() ** 2)
    return float(np.log(kurt(out48) / kurt(noise_in48)))
