# Development scripts

These tools are for diagnosis and development, not part of the installed runtime.

- `record-vr-movement.py`: records local movement telemetry; the default output is the repository's ignored `captures/live-game/` directory.
- `simulate-gait-direction.py`: synthetic gait and direction simulation (requires NumPy).
- `simulate-strap-heading.py`: synthetic strap heading simulation (requires NumPy).

Run each script with `--help` for options. Simulated results are not evidence
of physical tracking accuracy. Review real recordings for private data before sharing.
