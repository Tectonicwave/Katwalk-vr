# Third-party licenses

The current KAT Walk for Linux development tree contains material from
BBPSBB's katwalk-linux, whose original distribution is under the GNU Affero
General Public License, version 3 (see the [original AGPLv3 terms](https://www.gnu.org/licenses/agpl-3.0.html)). The native port
and subsequent modifications retain that licensing baseline.

Bundled third-party material retains its own licence terms. The SDK and JSON
headers have permissive licences; the optional voice-authoring tool also
includes a GPL-3.0-or-later eSpeak NG header. See
[source provenance](docs/source-provenance.md) for the release and replacement
gates. This inventory is not a certification that all binary redistribution
obligations have been satisfied.

## OpenVR headers

`openvr-driver/openvr/headers/openvr_driver.h` is from the OpenVR SDK by Valve Corporation, under
the BSD-3-Clause license.

```
Copyright (c) 2015, Valve Corporation
All rights reserved.

Redistribution and use in source and binary forms, with or without modification,
are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
this list of conditions and the following disclaimer in the documentation and/or
other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its contributors
may be used to endorse or promote products derived from this software without
specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## OpenXR headers

`openxr-driver/openxr/headers/openxr.h`, `openxr_loader_negotiation.h`, `openxr_platform.h`,
and `openxr_platform_defines.h` are from the OpenXR SDK by The Khronos Group Inc., dual-licensed under
Apache-2.0 OR MIT (the `SPDX-License-Identifier` is kept in each file). Used here under the MIT
option:

```
Copyright 2017-2026 The Khronos Group Inc.

Permission is hereby granted, free of charge, to any person obtaining a copy of this
software and associated documentation files (the "Software"), to deal in the Software
without restriction, including without limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons
to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or
substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED,
INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR
PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE
FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

## JSON for Modern C++

`cpp-native/include/nlohmann/json.hpp` is the single-header release of
[JSON for Modern C++ v3.11.3](https://github.com/nlohmann/json/tree/v3.11.3)
by Niels Lohmann, distributed under the MIT license. Its accompanying license
is retained at [cpp-native/include/nlohmann/LICENSE.MIT](cpp-native/include/nlohmann/LICENSE.MIT).

Source SHA-256: `9bea4c8066ef4a1c206b2be5a36302f8926f7fdc6087af5d20b417d0cf103ea6`.

## Optional native Kokoro voice authoring

The source-only vendored headers, Kokoro vocabulary/configuration, eSpeak NG GPLv3
notice, ONNX Runtime MIT notice, and librosa-compatible trim attribution are listed
with their exact upstream versions and scope in
[`cpp-native/vendor/NOTICE.md`](cpp-native/vendor/NOTICE.md). The eSpeak NG library
and ONNX Runtime shared library are linked from the local system; neither runtime
library, the Kokoro model, nor the voice bank is redistributed in this repository.

## Linux Rust dependencies

See the [locked Linux dependency notice inventory](licenses/rust-linux/README.md)
for preserved licence texts and their source references. This covers the
resolved graph, including font notices, but does not clear all-platform
dependencies, system libraries or generated audio assets for redistribution.
