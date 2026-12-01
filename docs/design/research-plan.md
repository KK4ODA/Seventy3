# Phase 7: research plan

Each item below changes how Seventy3 sounds, so each must first show a
measured improvement on held-out recordings (`s73 eval`, `s73 optimise`,
`docs/evaluation.md`) **and** win a blind listening comparison (Audio Lab >
Blind test) before it becomes a default. The measuring half can run
unattended; the listening half needs the operator.

## Findings so far

- **NR2 artifact-filter threshold.** Starting from the hand-tuned 0.2.5 NR2,
  the built-in optimiser's one change, `nr2.ae.zeta` 0.5 → 0.35, is better
  on the 0.2.5 bench's held-out speakers (score +2.1, 95 % interval +0.7 to
  +3.8): speech kept −1.4 → −0.7 dB, same noise removed (18.2 dB) and
  musical noise (0.31). Next: a blind test against 0.5 on the operator's
  own recordings; if it wins, change the default.
- **Small tuning sets overfit.** From WDSP's constants, the optimiser met the
  musical-noise limit on 8 tuning items and broke it on 16 others (0.82),
  through a few chirpy recordings the tuning set lacked. The readiness check
  and the verdict now say so; more recordings, not more search, is the fix.

## Candidates, in order

1. **Tune by ear.** Use `listening.jsonl` (the Lab's blind tests) as
   pairwise preferences (Bradley–Terry) to weigh the objective's terms for
   this operator. Needs 30-50 judgements.
2. **QRN handling.** Static crashes are longer than the noise blanker's
   isolation window and pass to the NR, whose noise estimate jumps. Mark
   impulse stretches in the Library (Suggest finds clicks), then measure
   `impulse_peak_drop_db` and the noise estimate's recovery for a
   crash-aware NB (longer isolation, soft gating) against the current one.
3. **Comb notch for power-line and switching-supply buzz.** A harmonic
   comb locked to the measured fundamental (50/60 Hz multiples, or a
   supply's switching frequency), where ANF's single LMS notch can't
   follow many lines. Measure on recordings marked *Power-line buzz*.
4. **Mistuning assistant.** SSB voice slightly off frequency sounds unnatural
   and NR treats it worse. Estimate the offset from the speech harmonics'
   spacing against their absolute frequencies, and suggest a RIT offset
   (Seventy3 can apply it over CAT). Validate on mixtures shifted by known
   offsets.
5. **Before the rig's AGC (Seventy3 only).** IQ recordings (`kind: iq`)
   carry the signal before the TS-480's AGC pumps the noise floor. A
   software SSB demodulator from the IQ, with NR ahead of a gentle AGC,
   could avoid the pumping the bench's AGC model shows. Large; start by
   measuring level wobble on IQ-derived audio against the rig's.
6. **SSB-trained neural NR.** RNNoise trained on narrowband SSB speech and
   real HF noise (the mixtures `s73 mix` makes are the training data).
   Large; needs a training pipeline and model licensing care.

For each: a branch, a dataset (recordings plus `s73 mix` sets with the
operator's noise), `s73 eval` against the current default on the checking
split, a report, then the blind test.
