# Vendored source notices

## Kokoro ONNX frontend data

`kokoro-onnx-0.5.0/config.json` is copied from the upstream `kokoro-onnx` 0.5.0
source distribution. It contains the exact v1.0 phoneme vocabulary and model
configuration used by the native calibration asset generator. The upstream MIT
license is included beside it.

Upstream source distribution SHA-256:

`5beb15f085e2828ed8d493f792c079af857103ab2dceaa1e112b1760587ac96a`

## eSpeak NG API header

`espeak-ng-1.52.0/speak_lib.h` is copied from the eSpeak NG 1.52.0 source tree.
The header is licensed GPL-3.0-or-later; its original copyright and licence
notice are retained, and the GPLv3 text is included in that directory. The developer
voice generator dynamically links the system `libespeak-ng.so.1`; it is not
linked into the KatWalk daemon, overlay, or normal tools executable.

## ONNX Runtime API headers

`onnxruntime-1.26.0/` contains the official ONNX Runtime v1.26.0 C/C++ API
headers, including the execution-provider C API header referenced by the main
API header. The upstream MIT license is included in that directory. These are
headers only; no ONNX Runtime library or model is vendored.

## Audio trimming

The small RMS/frame trim implementation in `voice_generator.cpp` reproduces
the defaults used by `kokoro-onnx` 0.5.0's extracted librosa trim helper:
`top_db=60`, `ref=np.max`, `frame_length=2048`, `hop_length=512`, centered
zero-padding. The source helper carries this notice:

Copyright (c) 2013--2023, librosa development team.

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH
REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY
AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT,
INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES WHATSOEVER RESULTING FROM
LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR
OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR
PERFORMANCE OF THIS SOFTWARE.

The GPL-licensed `phonemizer-fork` Python source is not vendored. The C++ tool
calls the documented eSpeak NG C API directly and ports the Kokoro tokenizer
and fixed-prompt punctuation behavior. Because the linked eSpeak NG library is
GPLv3, `katwalk-voicegen` remains a separate developer-only asset-authoring
tool, not a production runtime component.
