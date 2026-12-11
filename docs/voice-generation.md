# Calibration voice asset authoring

The calibration UI consumes the eleven checked-in PCM files under
`native-ui/assets/voice/`. The generator is an asset-authoring tool; the UI
embeds the existing PCM assets.

`cpp-native/bin/katwalk-voicegen` is the canonical native C++ generator. It is
intentionally excluded from `make all` and from the daemon, overlay and normal
tools link targets.

The native generator uses this contract:

- Kokoro v1.0 ONNX model and `voices-v1.0.bin` voice bank.
- `bf_emma`, `speed=1.12`, `lang=en-gb`.
- The eleven fixed calibration prompt strings.
- 24 kHz mono output, trim enabled, finite-sample and duration guards.
- Clip to [-1, 1], multiply by 32767, round-to-nearest-even, then little-endian
  signed 16-bit PCM; reject a peak of 1000 or lower.

## Build

The native authoring tool uses the already-installed system
`libespeak-ng.so.1`, `libonnxruntime.so.1`, and zlib. Matching API headers and
the Kokoro vocabulary data are vendored as source only under
`cpp-native/vendor/`; no runtime library, model, or voice bank is included.

```sh
make -C cpp-native voicegen
```

## Test without touching the bundled assets

This mode phonemizes and runs all eleven prompts through Kokoro, then validates
the trimmed audio and PCM conversion. It does not create or modify any PCM file:

```sh
make -C cpp-native voicegen-test KOKORO_MODEL_DIR="/path/to/kokoro-model"
```

## Generate into a separate directory

The native tool requires an explicit directory that does not already exist. It
stages the complete set beside the destination and publishes it atomically, so
an existing directory such as `native-ui/assets/voice` cannot be overwritten:

```sh
cpp-native/bin/katwalk-voicegen \
  --model-dir "/path/to/kokoro-model" \
  --output-dir "$HOME/tmp/katwalk-calibration-voice"
```

`--self-test` performs the same checks without writing output. Generation writes
all eleven validated files into one newly published directory.

## Licensing boundary

The C++ voice generator links the system GPLv3 eSpeak NG library. It is kept as
a separate developer tool and must not be linked into the production daemon,
overlay, or runtime binaries without a separate licensing review.
