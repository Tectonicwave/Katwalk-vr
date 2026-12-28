#include "voice_generator.hpp"

#include "common.hpp"

#include "onnxruntime_cxx_api.h"
#include "speak_lib.h"
#include <zlib.h>
#include <linux/fs.h>

#include <algorithm>
#include <array>
#include <bit>
#include <cfenv>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <fcntl.h>
#include <fstream>
#include <limits>
#include <iostream>
#include <string_view>
#include <system_error>
#include <sys/syscall.h>
#include <unordered_map>
#include <unistd.h>

#ifndef KATWALK_KOKORO_VOCAB_DEFAULT
#define KATWALK_KOKORO_VOCAB_DEFAULT "vendor/kokoro-onnx-0.5.0/config.json"
#endif

namespace {

using namespace kat;

constexpr std::size_t kMaxPhonemeLength = 510;
constexpr std::size_t kVoiceFrames = 510;
constexpr std::size_t kStyleWidth = 256;
constexpr int kSampleRate = 24000;
constexpr float kSpeed = 1.12f;

struct Prompt {
    const char* name;
    const char* text;
};

constexpr std::array<Prompt, 16> kPrompts{{
    {"prepare", "Get strapped in and ready."},
    {"still", "Stand still."},
    {"fine", "Take small, slow steps."},
    {"walk", "Walk at your normal pace."},
    {"turn", "Keep walking. Turn left and right."},
    {"brisk", "Speed walk."},
    {"run", "Run at a comfortable pace."},
    {"shuffle", "Shuffle forward."},
    {"diagonal", "Walk diagonally left and right."},
    {"circle", "Walk in a circle."},
    {"reverse", "Step back, then left and right."},
    {"sprint", "Sprint at a safe pace."},
    {"stop", "Stop. Stand still."},
    {"done", "Recording complete."},
    {"applied", "Calibration applied successfully."},
    {"test", "You're ready to begin calibration."},
}};

using Vocab = std::unordered_map<std::string, std::int64_t>;

std::string trim_ascii(std::string value) {
    const auto first = value.find_first_not_of(" \t\r\n\f\v");

    if (first == std::string::npos)
        return {};

    const auto last = value.find_last_not_of(" \t\r\n\f\v");

    return value.substr(first, last - first + 1);
}

std::size_t utf8_width(unsigned char first) {
    if ((first & 0x80U) == 0)
        return 1;

    if ((first & 0xE0U) == 0xC0U)
        return 2;

    if ((first & 0xF0U) == 0xE0U)
        return 3;

    if ((first & 0xF8U) == 0xF0U)
        return 4;

    throw std::runtime_error("invalid UTF-8 lead byte in Kokoro phonemes");
}

template <typename Callback>
void for_each_utf8_codepoint(const std::string& value, Callback&& callback) {
    for (std::size_t offset = 0; offset < value.size();) {
        const auto width = utf8_width(static_cast<unsigned char>(value[offset]));

        if (offset + width > value.size())
            throw std::runtime_error("truncated UTF-8 codepoint in Kokoro phonemes");

        callback(std::string_view(value).substr(offset, width));
        offset += width;
    }
}

Vocab load_vocab(const fs::path& path) {
    const Json config = read_json(path);

    if (!config.contains("vocab") || !config.at("vocab").is_object())
        throw std::runtime_error("Kokoro config.json has no vocabulary object: " + path.string());

    Vocab vocab;

    for (const auto& [symbol, token] : config.at("vocab").items()) {
        if (!token.is_number_integer())
            throw std::runtime_error("Kokoro vocabulary contains a non-integer token");

        vocab.emplace(symbol, token.get<std::int64_t>());
    }

    if (vocab.empty())
        throw std::runtime_error("Kokoro vocabulary is empty");

    return vocab;
}

struct TextPiece {
    std::string text;
    std::string punctuation_after;
};

bool is_prompt_punctuation(char c) {
    // These are the punctuation characters used by the exact 16 prompts.
    // Kokoro 0.5.0's default punctuation set is broader; the fixed prompt set
    // only needs comma and period today.
    return c == ',' || c == '.';
}

std::vector<TextPiece> split_prompt_punctuation(const std::string& text) {
    std::vector<TextPiece> pieces;
    std::string current;

    for (std::size_t i = 0; i < text.size();) {
        if (!is_prompt_punctuation(text[i])) {
            current.push_back(text[i++]);
            continue;
        }

        std::string mark;

        while (!current.empty() && std::isspace(static_cast<unsigned char>(current.back()))) {
            mark.insert(mark.begin(), current.back());
            current.pop_back();
        }

        while (i < text.size() && is_prompt_punctuation(text[i]))
            mark.push_back(text[i++]);

        while (i < text.size() && std::isspace(static_cast<unsigned char>(text[i])))
            mark.push_back(text[i++]);

        pieces.push_back({std::move(current), std::move(mark)});
        current.clear();
    }

    pieces.push_back({std::move(current), {}});

    return pieces;
}

std::string phonemizer_postprocess(std::string line) {
    // Port of the relevant phonemizer-fork 3.3.2 EspeakBackend defaults:
    // with_stress=True, tie=False, default separator (phone="", word=" "),
    // strip=False, language_switch="keep-flags".
    line = trim_ascii(std::move(line));
    std::replace(line.begin(), line.end(), '\n', ' ');

    // Replace each non-overlapping pair of spaces once.
    std::string one_space_pass;
    one_space_pass.reserve(line.size());

    for (std::size_t i = 0; i < line.size();) {
        if (line[i] == ' ' && i + 1 < line.size() && line[i + 1] == ' ') {
            one_space_pass.push_back(' ');
            i += 2;
        } else {
            one_space_pass.push_back(line[i++]);
        }
    }

    line = std::move(one_space_pass);

    std::string collapsed;
    collapsed.reserve(line.size());
    bool previous_underscore = false;

    for (char c : line) {
        if (c == '_' && previous_underscore)
            continue;

        collapsed.push_back(c);
        previous_underscore = c == '_';
    }

    std::string result;
    result.reserve(collapsed.size());

    for (std::size_t i = 0; i < collapsed.size(); ++i) {
        if (collapsed[i] == '_' && i + 1 < collapsed.size() && collapsed[i + 1] == ' ')
            continue;

        if (collapsed[i] != '_')
            result.push_back(collapsed[i]);
    }

    return result;
}

class EspeakPhonemizer {
  public:
    EspeakPhonemizer() {
        // Use the installed eSpeak NG library and its
        // /usr/share/espeak-ng-data directory when path is null.
        sample_rate_ = espeak_Initialize(AUDIO_OUTPUT_SYNCHRONOUS, 0, nullptr, 0);

        if (sample_rate_ <= 0)
            throw std::runtime_error("cannot initialize installed eSpeak NG");

        initialized_ = true;

        const espeak_VOICE** voices = espeak_ListVoices(nullptr);
        std::string identifier;

        for (std::size_t i = 0; voices && voices[i]; ++i) {
            const espeak_VOICE* voice = voices[i];

            if (!voice->languages || !voice->identifier || voice->languages[0] == '\0')
                continue;
            // phonemizer-fork discards the first priority byte and picks the
            // first voice whose language field is exactly "en-gb".
            if (std::string(voice->languages + 1) == "en-gb") {
                identifier = voice->identifier;
                break;
            }
        }

        if (identifier.empty() || espeak_SetVoiceByName(identifier.c_str()) != EE_OK) {
            espeak_Terminate();
            initialized_ = false;

            throw std::runtime_error("installed eSpeak NG has no selectable en-gb voice");
        }

        voice_identifier_ = std::move(identifier);
    }

    ~EspeakPhonemizer() {
        if (initialized_)
            espeak_Terminate();
    }

    EspeakPhonemizer(const EspeakPhonemizer&) = delete;
    EspeakPhonemizer& operator=(const EspeakPhonemizer&) = delete;

    int sample_rate() const noexcept {
        return sample_rate_;
    }

    const std::string& voice_identifier() const noexcept {
        return voice_identifier_;
    }

    std::string phonemize(const std::string& text, const Vocab& vocab) const {
        const std::string normalized = trim_ascii(text); // Kokoro 0.5.0 normalize_text()
        const auto pieces = split_prompt_punctuation(normalized);
        std::string phonemes;

        for (const auto& piece : pieces) {
            if (!trim_ascii(piece.text).empty()) {
                if (!phonemes.empty() && !piece.punctuation_after.empty() &&
                    piece.punctuation_after.front() == ' ')
                    phonemes.push_back(' ');

                phonemes += phonemize_segment(piece.text);
            }
            phonemes += piece.punctuation_after;
        }

        phonemes = trim_ascii(std::move(phonemes));

        // Kokoro 0.5.0 Tokenizer.phonemize() removes every codepoint not in
        // DEFAULT_VOCAB before Tokenizer.tokenize() maps the remaining symbols.
        std::string filtered;
        for_each_utf8_codepoint(phonemes, [&](std::string_view symbol) {
            if (vocab.find(std::string(symbol)) != vocab.end())
                filtered.append(symbol);
        });

        return trim_ascii(std::move(filtered));
    }

  private:
    std::string phonemize_segment(const std::string& text) const {
        const void* cursor = text.c_str();
        std::string raw;

        while (cursor != nullptr) {
            // Exact phonemizer-fork wrapper settings for eSpeak >=1.49:
            // UTF-8 input, IPA output, underscore between phoneme symbols.
            const int phoneme_mode = (static_cast<int>('_') << 8) | espeakPHONEMES_IPA;
            const char* part = espeak_TextToPhonemes(&cursor, espeakCHARS_UTF8, phoneme_mode);

            if (part && *part) {
                if (!raw.empty())
                    raw.push_back(' ');

                raw += part;
            }
        }

        return phonemizer_postprocess(std::move(raw));
    }

    bool initialized_{false};
    int sample_rate_{0};
    std::string voice_identifier_;
};

std::vector<std::uint8_t> read_binary_file(const fs::path& path) {
    std::ifstream input(path, std::ios::binary);

    if (!input)
        throw std::runtime_error("cannot open " + path.string());

    input.seekg(0, std::ios::end);
    const auto end = input.tellg();

    if (end < 0)
        throw std::runtime_error("cannot size " + path.string());

    input.seekg(0, std::ios::beg);
    std::vector<std::uint8_t> bytes(static_cast<std::size_t>(end));

    if (!bytes.empty() && !input.read(reinterpret_cast<char*>(bytes.data()),
                                      static_cast<std::streamsize>(bytes.size())))
        throw std::runtime_error("cannot read " + path.string());

    return bytes;
}

std::uint16_t read_le16(const std::vector<std::uint8_t>& bytes, std::size_t offset) {
    if (offset + 2 > bytes.size())
        throw std::runtime_error("truncated ZIP/NPY data");

    return static_cast<std::uint16_t>(bytes[offset]) |
           static_cast<std::uint16_t>(bytes[offset + 1] << 8U);
}

std::uint32_t read_le32(const std::vector<std::uint8_t>& bytes, std::size_t offset) {
    if (offset + 4 > bytes.size())
        throw std::runtime_error("truncated ZIP/NPY data");

    return static_cast<std::uint32_t>(bytes[offset]) |
           (static_cast<std::uint32_t>(bytes[offset + 1]) << 8U) |
           (static_cast<std::uint32_t>(bytes[offset + 2]) << 16U) |
           (static_cast<std::uint32_t>(bytes[offset + 3]) << 24U);
}

std::vector<std::uint8_t> load_stored_npz_entry(const fs::path& path,
                                                const std::string& wanted_name) {
    const auto archive = read_binary_file(path);

    if (archive.size() < 22)
        throw std::runtime_error("voice bank is not a ZIP/NPZ archive");

    constexpr std::uint32_t kEndSignature = 0x06054b50U;
    constexpr std::uint32_t kCentralSignature = 0x02014b50U;
    constexpr std::uint32_t kLocalSignature = 0x04034b50U;
    const std::size_t lower_bound = archive.size() > 65557 ? archive.size() - 65557 : 0;
    std::size_t end_record = std::string::npos;

    for (std::size_t pos = archive.size() - 22;; --pos) {
        if (read_le32(archive, pos) == kEndSignature) {
            end_record = pos;
            break;
        }

        if (pos == lower_bound)
            break;
    }

    if (end_record == std::string::npos)
        throw std::runtime_error("voice bank has no ZIP end-of-central-directory record");

    const auto entries = read_le16(archive, end_record + 10);
    const auto central_size = read_le32(archive, end_record + 12);
    const auto central_offset = read_le32(archive, end_record + 16);

    if (static_cast<std::uint64_t>(central_offset) + central_size > archive.size())
        throw std::runtime_error("voice bank ZIP central directory is out of bounds");

    std::size_t pos = central_offset;

    for (std::uint16_t entry = 0; entry < entries; ++entry) {
        if (read_le32(archive, pos) != kCentralSignature)
            throw std::runtime_error("invalid ZIP central directory in voice bank");

        const auto method = read_le16(archive, pos + 10);
        const auto crc = read_le32(archive, pos + 16);
        const auto compressed_size = read_le32(archive, pos + 20);
        const auto uncompressed_size = read_le32(archive, pos + 24);
        const auto name_length = read_le16(archive, pos + 28);
        const auto extra_length = read_le16(archive, pos + 30);
        const auto comment_length = read_le16(archive, pos + 32);
        const auto local_offset = read_le32(archive, pos + 42);
        const std::size_t name_offset = pos + 46;

        if (name_offset + name_length > archive.size())
            throw std::runtime_error("truncated ZIP entry name in voice bank");

        const std::string name(reinterpret_cast<const char*>(archive.data() + name_offset),
                               name_length);

        if (name == wanted_name) {
            // The actual voices-v1.0.bin stores each NPY member uncompressed.
            // Refuse other methods rather than silently adding a runtime dependency.
            if (method != 0 || compressed_size != uncompressed_size)
                throw std::runtime_error("voice bank NPY entry is not ZIP_STORED");

            if (read_le32(archive, local_offset) != kLocalSignature)
                throw std::runtime_error("invalid local ZIP header for " + wanted_name);

            const auto local_name_length = read_le16(archive, local_offset + 26);
            const auto local_extra_length = read_le16(archive, local_offset + 28);
            const std::size_t data_offset = static_cast<std::size_t>(local_offset) + 30 +
                                            local_name_length + local_extra_length;

            if (data_offset + uncompressed_size > archive.size())
                throw std::runtime_error("truncated NPY entry in voice bank");

            const auto* data = archive.data() + data_offset;
            const auto actual_crc = crc32(0L, data, static_cast<uInt>(uncompressed_size));

            if (actual_crc != crc)
                throw std::runtime_error("CRC mismatch in voice bank entry " + wanted_name);

            return {data, data + uncompressed_size};
        }

        pos = name_offset + name_length + extra_length + comment_length;
    }

    throw std::runtime_error("voice " + wanted_name + " not found in " + path.string());
}

std::vector<float> load_voice_bank(const fs::path& path) {
    static_assert(std::endian::native == std::endian::little,
                  "Kokoro NPY voice bank reader currently requires little-endian host");
    const auto npy = load_stored_npz_entry(path, "bf_emma.npy");

    if (npy.size() < 10 || std::memcmp(npy.data(), "\x93NUMPY", 6) != 0)
        throw std::runtime_error("bf_emma entry is not a valid NPY file");

    const auto major = npy[6];
    std::size_t header_length = 0;
    std::size_t data_offset = 0;

    if (major == 1) {
        header_length = static_cast<std::size_t>(npy[8]) | (static_cast<std::size_t>(npy[9]) << 8U);
        data_offset = 10 + header_length;
    } else if (major == 2 || major == 3) {
        if (npy.size() < 12)
            throw std::runtime_error("truncated NPY v2/v3 header");

        header_length =
            static_cast<std::size_t>(npy[8]) | (static_cast<std::size_t>(npy[9]) << 8U) |
            (static_cast<std::size_t>(npy[10]) << 16U) | (static_cast<std::size_t>(npy[11]) << 24U);
        data_offset = 12 + header_length;
    } else {
        throw std::runtime_error("unsupported NPY version in bf_emma voice entry");
    }

    if (data_offset > npy.size())
        throw std::runtime_error("NPY header exceeds bf_emma entry");

    const std::string header(reinterpret_cast<const char*>(npy.data() + (major == 1 ? 10 : 12)),
                             header_length);

    if (header.find("'<f4'") == std::string::npos ||
        header.find("fortran_order': False") == std::string::npos ||
        header.find("(510, 1, 256)") == std::string::npos)
        throw std::runtime_error(
            "bf_emma NPY dtype/order/shape differs from expected (510,1,256) float32");

    constexpr std::size_t count = kVoiceFrames * kStyleWidth;

    if (npy.size() - data_offset != count * sizeof(float))
        throw std::runtime_error("bf_emma NPY payload size does not match 510x1x256 float32");

    std::vector<float> values(count);
    std::memcpy(values.data(), npy.data() + data_offset, count * sizeof(float));

    if (!std::all_of(values.begin(), values.end(),
                     [](float value) { return std::isfinite(value); }))
        throw std::runtime_error("bf_emma voice bank contains non-finite values");

    return values;
}

std::array<float, kStyleWidth> voice_style(const std::vector<float>& bank,
                                           std::size_t token_count) {
    if (token_count >= kVoiceFrames)
        throw std::runtime_error("phoneme token count is outside bf_emma voice style table");

    std::array<float, kStyleWidth> result{};
    const std::size_t offset = token_count * kStyleWidth;
    std::copy_n(bank.begin() + static_cast<std::ptrdiff_t>(offset), kStyleWidth, result.begin());

    return result;
}

std::vector<std::int64_t> tokenize(const std::string& phonemes, const Vocab& vocab) {
    std::vector<std::int64_t> tokens;
    for_each_utf8_codepoint(phonemes, [&](std::string_view symbol) {
        const auto found = vocab.find(std::string(symbol));

        if (found != vocab.end())
            tokens.push_back(found->second);
    });

    if (phonemes.size() > 0 && tokens.size() > kMaxPhonemeLength)
        throw std::runtime_error(
            "text is too long; Kokoro v0.5.0 permits at most 510 phoneme tokens");

    if (tokens.empty())
        throw std::runtime_error("no phonemes remain in the Kokoro vocabulary");

    return tokens;
}

class KokoroSession {
  public:
    explicit KokoroSession(const fs::path& model_path)
        : env_(ORT_LOGGING_LEVEL_WARNING, "katwalk-calibration-voicegen"),
          session_(env_, model_path.c_str(), options_) {
        const std::array<std::string, 3> expected_inputs{"tokens", "style", "speed"};
        const std::array<std::string, 1> expected_outputs{"audio"};
        Ort::AllocatorWithDefaultOptions allocator;

        if (session_.GetInputCount() != expected_inputs.size() ||
            session_.GetOutputCount() != expected_outputs.size())
            throw std::runtime_error(
                "Kokoro ONNX graph input/output count differs from v1.0 contract");

        for (std::size_t i = 0; i < expected_inputs.size(); ++i) {
            auto name = session_.GetInputNameAllocated(i, allocator);

            if (!name || expected_inputs[i] != name.get())
                throw std::runtime_error(
                    "Kokoro ONNX input order/name differs from tokens,style,speed");
        }

        auto output = session_.GetOutputNameAllocated(0, allocator);

        if (!output || expected_outputs[0] != output.get())
            throw std::runtime_error("Kokoro ONNX output is not named audio");
    }

    std::vector<float> infer(const std::vector<std::int64_t>& phoneme_tokens,
                             const std::array<float, kStyleWidth>& style) {
        std::vector<std::int64_t> tokens;
        tokens.reserve(phoneme_tokens.size() + 2);
        tokens.push_back(0);
        tokens.insert(tokens.end(), phoneme_tokens.begin(), phoneme_tokens.end());
        tokens.push_back(0);
        const std::array<float, 1> speed{kSpeed};

        const std::array<std::int64_t, 2> token_shape{1, static_cast<std::int64_t>(tokens.size())};
        const std::array<std::int64_t, 2> style_shape{1, static_cast<std::int64_t>(kStyleWidth)};
        const std::array<std::int64_t, 1> speed_shape{1};
        Ort::MemoryInfo memory = Ort::MemoryInfo::CreateCpu(OrtArenaAllocator, OrtMemTypeDefault);

        std::vector<Ort::Value> inputs;
        inputs.reserve(3);
        inputs.emplace_back(Ort::Value::CreateTensor<std::int64_t>(
            memory, tokens.data(), tokens.size(), token_shape.data(), token_shape.size()));
        inputs.emplace_back(
            Ort::Value::CreateTensor<float>(memory, const_cast<float*>(style.data()), style.size(),
                                            style_shape.data(), style_shape.size()));
        inputs.emplace_back(
            Ort::Value::CreateTensor<float>(memory, const_cast<float*>(speed.data()), speed.size(),
                                            speed_shape.data(), speed_shape.size()));

        constexpr std::array<const char*, 3> input_names{"tokens", "style", "speed"};
        constexpr std::array<const char*, 1> output_names{"audio"};
        auto outputs = session_.Run(Ort::RunOptions{nullptr}, input_names.data(), inputs.data(),
                                    inputs.size(), output_names.data(), output_names.size());

        if (outputs.size() != 1 || !outputs[0].IsTensor())
            throw std::runtime_error("Kokoro ONNX inference returned no audio tensor");

        const auto info = outputs[0].GetTensorTypeAndShapeInfo();

        if (info.GetElementType() != ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT)
            throw std::runtime_error("Kokoro ONNX audio output is not float32");

        const auto count = info.GetElementCount();

        if (count == 0)
            throw std::runtime_error("Kokoro ONNX returned empty audio");

        const float* data = outputs[0].GetTensorData<float>();
        std::vector<float> audio(data, data + count);

        if (!std::all_of(audio.begin(), audio.end(),
                         [](float value) { return std::isfinite(value); }))
            throw std::runtime_error("Kokoro ONNX returned non-finite audio");

        return audio;
    }

  private:
    Ort::Env env_;
    Ort::SessionOptions options_;
    Ort::Session session_;
};

std::pair<std::size_t, std::size_t> librosa_trim_bounds(const std::vector<float>& audio) {
    // Exact librosa trim defaults used by kokoro-onnx 0.5.0:
    // top_db=60, ref=np.max, frame_length=2048, hop_length=512, center=True.
    constexpr std::size_t frame_length = 2048;
    constexpr std::size_t hop_length = 512;
    constexpr std::size_t pad = frame_length / 2;

    if (audio.empty())
        return {0, 0};

    std::vector<float> padded(audio.size() + 2 * pad, 0.0f);
    std::copy(audio.begin(), audio.end(), padded.begin() + static_cast<std::ptrdiff_t>(pad));
    const std::size_t frame_count = audio.size() / hop_length + 1;
    std::vector<float> rms(frame_count, 0.0f);
    float reference = 0.0f;

    for (std::size_t frame = 0; frame < frame_count; ++frame) {
        const std::size_t start = frame * hop_length;
        float sum = 0.0f;

        for (std::size_t i = 0; i < frame_length; ++i) {
            const float sample = padded[start + i];
            sum += sample * sample;
        }

        rms[frame] = std::sqrt(sum / static_cast<float>(frame_length));
        reference = std::max(reference, rms[frame]);
    }

    const double reference_db = 20.0 * std::log10(std::max(1.0e-5, static_cast<double>(reference)));
    std::size_t first = frame_count;
    std::size_t last = 0;

    for (std::size_t frame = 0; frame < frame_count; ++frame) {
        const double level_db =
            20.0 * std::log10(std::max(1.0e-5, static_cast<double>(rms[frame])));

        if (level_db - reference_db > -60.0) {
            first = std::min(first, frame);
            last = frame;
        }
    }

    if (first == frame_count)
        return {0, 0};

    const std::size_t start = std::min(audio.size(), first * hop_length);
    const std::size_t end = std::min(audio.size(), (last + 1) * hop_length);

    return {start, end};
}

std::vector<float> trim_audio(const std::vector<float>& audio) {
    const auto [start, end] = librosa_trim_bounds(audio);

    if (end < start)
        throw std::runtime_error("invalid librosa-compatible trim interval");

    return {audio.begin() + static_cast<std::ptrdiff_t>(start),
            audio.begin() + static_cast<std::ptrdiff_t>(end)};
}

std::vector<std::int16_t> quantize_pcm(const std::vector<float>& audio) {
    if (audio.empty() || audio.size() >= static_cast<std::size_t>(kSampleRate * 3))
        throw std::runtime_error(
            "calibration phrase audio must contain between 1 and 71999 samples");

    if (!std::all_of(audio.begin(), audio.end(), [](float value) { return std::isfinite(value); }))
        throw std::runtime_error("calibration phrase audio contains non-finite samples");

    if (std::fesetround(FE_TONEAREST) != 0)
        throw std::runtime_error("cannot set round-to-nearest-even for PCM conversion");

    std::vector<std::int16_t> pcm;
    pcm.reserve(audio.size());
    std::int32_t peak = 0;

    for (float sample : audio) {
        const float clipped = std::clamp(sample, -1.0f, 1.0f);
        const float scaled = clipped * 32767.0f;
        const auto rounded = static_cast<std::int32_t>(std::nearbyint(scaled));
        const auto value = static_cast<std::int16_t>(rounded);
        pcm.push_back(value);
        peak = std::max(peak, std::abs(static_cast<std::int32_t>(value)));
    }

    if (peak <= 1000)
        throw std::runtime_error("calibration phrase PCM peak must exceed 1000");

    return pcm;
}

struct GeneratedAsset {
    std::string name;
    std::string phonemes;
    std::size_t token_count{0};
    std::vector<std::int16_t> pcm;
};

std::vector<GeneratedAsset> generate_all(const fs::path& model_dir, const fs::path& vocab_path) {
    const fs::path model_path = model_dir / "kokoro-v1.0.onnx";
    const fs::path voices_path = model_dir / "voices-v1.0.bin";

    if (!fs::is_regular_file(model_path))
        throw std::runtime_error("missing Kokoro model: " + model_path.string());

    if (!fs::is_regular_file(voices_path))
        throw std::runtime_error("missing Kokoro voice bank: " + voices_path.string());

    const Vocab vocab = load_vocab(vocab_path);
    EspeakPhonemizer phonemizer;

    if (phonemizer.sample_rate() <= 0 || phonemizer.voice_identifier().empty())
        throw std::runtime_error("eSpeak NG phonemizer initialization was incomplete");

    const auto voice_bank = load_voice_bank(voices_path);
    KokoroSession session(model_path);

    std::vector<GeneratedAsset> assets;
    assets.reserve(kPrompts.size());

    for (const auto& prompt : kPrompts) {
        GeneratedAsset asset;
        asset.name = prompt.name;
        asset.phonemes = phonemizer.phonemize(prompt.text, vocab);
        const auto tokens = tokenize(asset.phonemes, vocab);
        asset.token_count = tokens.size();
        const auto style = voice_style(voice_bank, tokens.size());
        auto audio = session.infer(tokens, style);
        audio = trim_audio(audio); // Kokoro.create() defaults trim=True.
        asset.pcm = quantize_pcm(audio);
        assets.push_back(std::move(asset));
    }

    return assets;
}

std::vector<std::uint8_t> pcm_bytes(const std::vector<std::int16_t>& pcm) {
    static_assert(std::endian::native == std::endian::little,
                  "calibration PCM writer currently requires little-endian host");
    std::vector<std::uint8_t> bytes(pcm.size() * sizeof(std::int16_t));

    if (!bytes.empty())
        std::memcpy(bytes.data(), pcm.data(), bytes.size());

    return bytes;
}

void write_new_file(const fs::path& path, const std::vector<std::uint8_t>& bytes) {
    std::string pattern = path.string() + ".tmp.XXXXXX";
    std::vector<char> temporary(pattern.begin(), pattern.end());
    temporary.push_back('\0');
    safety::UniqueFd fd(::mkstemp(temporary.data()));

    if (!fd)
        throw std::system_error(errno, std::generic_category(), "create temporary PCM");

    try {
        const int flags = ::fcntl(fd.get(), F_GETFD);

        if (flags < 0 || ::fcntl(fd.get(), F_SETFD, flags | FD_CLOEXEC) < 0)
            throw std::system_error(errno, std::generic_category(),
                                    "set temporary PCM close-on-exec");

        safety::write_all(fd.get(), std::as_bytes(std::span<const std::uint8_t>(bytes)));

        if (::fsync(fd.get()) < 0)
            throw std::system_error(errno, std::generic_category(), "sync PCM");

        const int close_result = fd.close();

        if (close_result < 0)
            throw std::system_error(errno, std::generic_category(), "close PCM");
        // link() publishes atomically and fails rather than replacing an existing asset.
        if (::link(temporary.data(), path.c_str()) < 0)
            throw std::system_error(errno, std::generic_category(),
                                    "publish PCM without overwrite");

        if (::unlink(temporary.data()) < 0) {
            const int saved_errno = errno;
            (void)::unlink(path.c_str());

            throw std::system_error(saved_errno, std::generic_category(),
                                    "remove temporary PCM link");
        }
    } catch (...) {
        (void)fd.reset();
        (void)::unlink(temporary.data());

        throw;
    }
}

void sync_directory(const fs::path& path) {
    safety::UniqueFd fd(::open(path.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW));

    if (!fd)
        throw std::system_error(errno, std::generic_category(), "open output directory");

    if (::fsync(fd.get()) < 0)
        throw std::system_error(errno, std::generic_category(), "sync output directory");
}

void publish_assets_directory(const fs::path& output_dir,
                              const std::vector<GeneratedAsset>& assets) {
    if (output_dir.filename().empty())
        throw std::invalid_argument("--output-dir must name a new directory");

    const fs::path parent = output_dir.has_parent_path() ? output_dir.parent_path() : fs::path(".");
    fs::create_directories(parent);

    // Stage the complete set beside its destination, then publish the whole
    // directory with RENAME_NOREPLACE. A failed write cannot leave half a set
    // in the requested output location, and an existing directory is safe.
    std::string pattern = (parent / (output_dir.filename().string() + ".tmp.XXXXXX")).string();
    std::vector<char> temporary(pattern.begin(), pattern.end());
    temporary.push_back('\0');
    char* created = ::mkdtemp(temporary.data());

    if (!created)
        throw std::system_error(errno, std::generic_category(), "create voice staging directory");

    const fs::path staging(created);
    bool published = false;

    struct StagingCleanup {
        const fs::path& path;
        bool& published;

        ~StagingCleanup() noexcept {
            if (!published) {
                std::error_code ignored;
                fs::remove_all(path, ignored);
            }
        }
    } cleanup{staging, published};

    for (const auto& asset : assets)
        write_new_file(staging / (asset.name + ".pcm"), pcm_bytes(asset.pcm));

    sync_directory(staging);

    if (::syscall(SYS_renameat2, AT_FDCWD, staging.c_str(), AT_FDCWD, output_dir.c_str(),
                  RENAME_NOREPLACE) < 0)
        throw std::system_error(errno, std::generic_category(),
                                "publish complete voice asset directory");

    published = true;
    sync_directory(parent);
}

void print_usage(std::ostream& out) {
    out << "Usage:\n"
        << "  katwalk-voicegen --model-dir PATH --self-test [--vocab PATH]\n"
        << "  katwalk-voicegen --model-dir PATH --output-dir NEW_DIRECTORY [--vocab PATH]\n\n"
        << "Native Kokoro v1.0 calibration asset generator.\n"
        << "The output mode never overwrites existing .pcm files.\n"
        << "All sixteen PCM files are validated before any output is written.\n";
}

void test_output_directory_publication() {
    char root_template[] = "/tmp/katwalk-voicegen-test.XXXXXX";
    char* root_name = ::mkdtemp(root_template);

    if (!root_name)
        throw std::system_error(errno, std::generic_category(), "create voicegen test directory");

    const fs::path root(root_name);
    const fs::path output = root / "generated";
    std::vector<GeneratedAsset> fixtures;
    fixtures.reserve(kPrompts.size());

    for (const auto& prompt : kPrompts)
        fixtures.push_back({prompt.name, {}, 0, {0, 1200, -1200}});

    try {
        publish_assets_directory(output, fixtures);
        std::size_t file_count = 0;

        for (const auto& entry : fs::directory_iterator(output)) {
            if (!entry.is_regular_file())
                throw std::runtime_error("voicegen output contains a non-file entry");

            ++file_count;
        }

        if (file_count != kPrompts.size())
            throw std::runtime_error("voicegen output did not publish all sixteen files");

        for (const auto& prompt : kPrompts) {
            if (!fs::is_regular_file(output / (std::string(prompt.name) + ".pcm")))
                throw std::runtime_error(std::string("voicegen output is missing ") + prompt.name);
        }

        const auto original = read_binary_file(output / "prepare.pcm");
        bool refused_existing = false;

        try {
            publish_assets_directory(output, fixtures);
        } catch (const std::system_error& error) {
            refused_existing = error.code() == std::errc::file_exists;
        }

        if (!refused_existing)
            throw std::runtime_error("voicegen did not refuse an existing output directory");

        if (read_binary_file(output / "prepare.pcm") != original)
            throw std::runtime_error("voicegen changed an existing output file");
    } catch (...) {
        std::error_code ignored;
        fs::remove_all(root, ignored);

        throw;
    }

    std::error_code ignored;
    fs::remove_all(root, ignored);
}

} // namespace

namespace kat {

static void test_pcm_quantization_and_trim() {
    const std::vector<float> quantization_input{-2.0f, -1.0f, -0.5f, 0.0f, 0.5f, 1.0f, 2.0f};
    const auto quantized = quantize_pcm(quantization_input);
    const std::array<std::int16_t, 7> quantization_expected{-32767, -32767, -16384, 0,
                                                            16384,  32767,  32767};

    if (!std::equal(quantized.begin(), quantized.end(), quantization_expected.begin()))
        throw std::runtime_error("PCM clip/round-to-nearest-even unit test failed");

    bool rejected_silence = false;

    try {
        (void)quantize_pcm(std::vector<float>(16, 0.0f));
    } catch (const std::runtime_error&) {
        rejected_silence = true;
    }

    if (!rejected_silence)
        throw std::runtime_error("PCM silence guard unit test failed");

    bool rejected_nonfinite = false;

    try {
        (void)quantize_pcm({std::numeric_limits<float>::quiet_NaN(), 0.5f});
    } catch (const std::runtime_error&) {
        rejected_nonfinite = true;
    }

    if (!rejected_nonfinite)
        throw std::runtime_error("PCM non-finite guard unit test failed");

    std::vector<float> trim_input(12000, 0.0f);
    std::fill(trim_input.begin() + 2500, trim_input.begin() + 9500, 0.5f);
    const auto [trim_start, trim_end] = librosa_trim_bounds(trim_input);

    if (trim_start == 0 || trim_end >= trim_input.size() || trim_end <= trim_start)
        throw std::runtime_error("librosa-compatible trim unit test failed");
}

int run_voice_generator_tests(const fs::path& model_dir, const fs::path& vocab_path) {
    if (kPrompts.size() != 16)
        throw std::runtime_error("calibration prompt count changed");

    const Vocab vocab = load_vocab(vocab_path);
    EspeakPhonemizer phonemizer;

    if (phonemizer.voice_identifier() != "gmw/en")
        throw std::runtime_error("unexpected first en-gb eSpeak voice: " +
                                 phonemizer.voice_identifier());

    std::vector<std::vector<std::int64_t>> token_sets;

    for (const auto& prompt : kPrompts) {
        auto value = phonemizer.phonemize(prompt.text, vocab);

        if (value.empty())
            throw std::runtime_error(std::string("empty phonemization for ") + prompt.name);

        auto tokens = tokenize(value, vocab);

        if (tokens.empty() || tokens.size() >= kVoiceFrames)
            throw std::runtime_error(std::string("invalid token count for ") + prompt.name);

        token_sets.push_back(std::move(tokens));
    }

    const auto voice_bank = load_voice_bank(model_dir / "voices-v1.0.bin");

    if (voice_bank.size() != kVoiceFrames * kStyleWidth)
        throw std::runtime_error("bf_emma style bank has the wrong element count");

    (void)voice_style(voice_bank, token_sets.front().size());

    test_pcm_quantization_and_trim();
    test_output_directory_publication();

    KokoroSession session(model_dir / "kokoro-v1.0.onnx");

    for (std::size_t i = 0; i < token_sets.size(); ++i) {
        const auto style = voice_style(voice_bank, token_sets[i].size());
        const auto audio = session.infer(token_sets[i], style);

        if (audio.empty() || audio.size() >= static_cast<std::size_t>(kSampleRate * 3) ||
            !std::all_of(audio.begin(), audio.end(),
                         [](float value) { return std::isfinite(value); }))
            throw std::runtime_error(std::string("Kokoro ONNX inference failed for ") +
                                     kPrompts[i].name);

        const auto trimmed = trim_audio(audio);
        const auto pcm = quantize_pcm(trimmed);

        if (pcm.empty())
            throw std::runtime_error(std::string("empty PCM output for ") + kPrompts[i].name);
    }

    std::cout << "PASS: 16 prompts, en-gb voice " << phonemizer.voice_identifier()
              << ", bf_emma voice bank, tokenizer, trim, PCM guards and 16 ORT inferences\n";

    return 0;
}

int run_voice_generator(int argc, char** argv) {
    fs::path model_dir;
    fs::path output_dir;
    fs::path vocab_path = KATWALK_KOKORO_VOCAB_DEFAULT;
    bool self_test = false;

    for (int i = 1; i < argc; ++i) {
        const std::string arg(argv[i]);

        if (arg == "--help" || arg == "-h") {
            print_usage(std::cout);

            return 0;
        }

        if (arg == "--model-dir" && i + 1 < argc)
            model_dir = argv[++i];
        else if (arg == "--output-dir" && i + 1 < argc)
            output_dir = argv[++i];
        else if (arg == "--vocab" && i + 1 < argc)
            vocab_path = argv[++i];
        else if (arg == "--self-test")
            self_test = true;
        else
            throw std::invalid_argument("unknown or incomplete voicegen option: " + arg);
    }

    if (model_dir.empty())
        throw std::invalid_argument("--model-dir is required");

    if (self_test) {
        if (!output_dir.empty())
            throw std::invalid_argument("--self-test cannot be combined with --output-dir");

        return run_voice_generator_tests(model_dir, vocab_path);
    }

    if (output_dir.empty())
        throw std::invalid_argument("--output-dir is required unless --self-test is selected");

    if (output_dir.filename().empty())
        throw std::invalid_argument("--output-dir must name a new directory");

    std::error_code output_error;
    const auto output_status = fs::symlink_status(output_dir, output_error);

    if (output_error && output_error != std::errc::no_such_file_or_directory)
        throw fs::filesystem_error("cannot inspect output directory", output_dir, output_error);

    if (!output_error && output_status.type() != fs::file_type::not_found)
        throw std::runtime_error("output directory already exists: " + output_dir.string());

    const auto assets = generate_all(model_dir, vocab_path);
    publish_assets_directory(output_dir, assets);

    for (const auto& asset : assets)
        std::cout << "WROTE " << (output_dir / (asset.name + ".pcm")).string() << " "
                  << asset.pcm.size() << " samples\n";

    return 0;
}

} // namespace kat
