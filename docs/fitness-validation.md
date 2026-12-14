# Local fitness validation (diagnostic only)

Run only when the app publishes the full fitness telemetry contract. The
recorder reads local state JSON; it never accesses a receiver, account, network,
or production history. It writes a **new** local JSONL file containing only
fitness fields and timing evidence. No live recording was performed during
development.

1. Wake both shoes and establish a stationary baseline. Start the recorder:

   ```sh
   python3 scripts/validate-fitness.py record --output /tmp/fitness-trial.jsonl
   ```

   Wait for the printed baseline. Both shoes must be ready and the candidate
   source supported. Default polling is 50 Hz, state age and polling gap
   limits are 250 ms (diagnostic coverage policies, not validated sensor
   thresholds). Do not move until the baseline. The output must not exist.

2. Perform one controlled trial. Independently count actual physical
   footfalls (preferably both feet separately) with another observer or
   synchronized video. Alternatively, manually read official Gateway totals
   before/after the *same* trial and subtract them; do not mix local and server
   counts or count other activity. Keep reference evidence independently.
   Stand still at the end until publication catches up, then Ctrl+C. Do not
   restart the app or change the device assignment during the trial.

3. Enter the real count delta, not an estimate inferred from cadence or a
   made-up example. Shell variables below must contain your actual observed
   counts:

   ```sh
   python3 scripts/validate-fitness.py compare /tmp/fitness-trial.jsonl \
       --reference-source manual --reference-total "$ACTUAL_TOTAL" \
       --reference-left "$ACTUAL_LEFT" --reference-right "$ACTUAL_RIGHT"
   ```

   Omit both per-foot flags if only total was measured. Use
   `--reference-source gateway` for an actual Gateway delta. A Gateway delta
   checks agreement with Gateway only, not physical ground contact.

The comparator reports cumulative left/right candidate and active-time
endpoint deltas, signed/absolute reference differences, sample and freshness
coverage, reset/generation issues. Missing/changed generation, counter
regression, missing or invalid state, unready or unsupported samples, stale
timestamps, publication/polling gaps, or incomplete captures are inconclusive
(exit 2). A complete comparison exits 0 with `comparison_only`, **not PASS**.
The recorded flags are sampled software telemetry, not physical proof; a
state snapshot cannot prove uninterrupted readiness between publications.
Even equality with a manual total is not validation of individual events or
general accuracy. No accepted tolerance or gait classification is invented.
Use stationary, slow walk, faster walk, running, single-foot/shuffle, pause,
and reconnection trials separately; invalid trials are not acceptance evidence.

Offline synthetic tests (not actual fitness evidence):
```sh
PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-validate-fitness.py
```
