#pragma once

#include <filesystem>

namespace kat {

// Developer-only calibration asset authoring. This is deliberately separate
// from the daemon and the normal katwalk-tools executable.
int run_voice_generator(int argc, char** argv);
int run_voice_generator_tests(const std::filesystem::path& model_dir,
                              const std::filesystem::path& vocab_path);

} // namespace kat
