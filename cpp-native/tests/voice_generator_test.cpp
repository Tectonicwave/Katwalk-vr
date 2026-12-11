#include "voice_generator.hpp"

#include <exception>
#include <iostream>

int main(int argc, char** argv) {
    if (argc != 3) {
        std::cerr << "Usage: voice-generator-test MODEL_DIR VOCAB_CONFIG.json\n";

        return 2;
    }

    try {
        return kat::run_voice_generator_tests(argv[1], argv[2]);
    } catch (const std::exception& error) {
        std::cerr << "voice-generator-test: " << error.what() << '\n';

        return 1;
    }
}
