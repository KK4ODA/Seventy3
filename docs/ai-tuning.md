# Tuning noise reduction with your recordings (and an AI agent)

Profiles > **Tune with your recordings…** opens the tuning wizard. It works
on the recordings marked **Use for tuning** in the Library that have
stretches marked *noise only* and *speech* (mark them by hand or with
**Suggest**, then confirm). Recordings from different days or bands are kept
apart: the result is tuned on some and checked on the others.

1. **Recordings**: what will be used, and what's missing (at least 3
   minutes of noise only, 5 of speech, two sessions).
2. **Station, modes and goal**: the modes and bands the profile is for, the
   profile to start from, the goal (`balanced`, `weak-signal`,
   `maximum-quiet`, `natural`, `cw`, `low-latency`; see
   [`evaluation.md`](evaluation.md)) and the longest acceptable delay.
3. Then either:
   - **Tune here**: Seventy3's own optimiser. It reports whether the result
     is better than the start on the recordings it wasn't tuned on; only
     then is it worth using. **Save as profile** keeps it.
   - **Prepare it for an AI coding agent**: exports a folder (in
     `Documents/Seventy3/AI`) for an agent that can read files and run
     commands. A chat assistant in a web browser can't do this.
4. **Bring the result back**: drop the agent's `results/profile.json` on the
   window. It is validated before it's added; compare it in the Audio Lab
   (load it into C) and use it from the profile manager, where **Undo** puts
   the previous settings back.

## The package

```text
S73-optimise_80m_LSB-USB_2026-12-01_125210Z/
  README.md          for you: how to use it, privacy
  PROMPT.md          for the agent: rules, parameters, dataset, procedure, deliverables
  dataset/           the recordings (or mixtures), splits fixed, manifest with SHA-256s
  station.json       radio and antenna; location and callsign only as you chose
  start-profile.json
  schema/            profile and parameter schemas, the eval results schema
  tools/s73          the command-line tool for this computer
  results/           where the agent writes runs, profile.json and report.md
```

The agent is told to use only `tools/s73`, never to change `dataset/`, to
tune on the `train` split, choose on `validation`, report once on `test`,
beat both the start and the built-in optimiser, and deliver a valid profile
with its provenance and a report suggesting stretches to listen to. If
nothing beats the start, delivering the start is a valid answer.

From the command line:

```bash
s73 package --dataset ~/Documents/Seventy3/Recordings --start factory:ssb-nr2 --out my-package \
    --modes LSB,USB --bands 80m --location grid4
```

### Privacy

- Recordings contain whatever was on the air, including other stations.
- The location can be left out, or given as a 4- or 6-character grid; the
  callsign is left out unless you ask; station notes are never included.
- Nothing is uploaded. The package is a folder on your computer; if you
  give it to a cloud-hosted agent, it leaves your computer then.
