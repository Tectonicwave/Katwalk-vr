#include "voice_generator.hpp"

#include <exception>
#include <iostream>

int main(int argc, char** argv) {
    try {
        return kat::run_voice_generator(argc, argv);
    } catch (const std::exception& error) {
        std::cerr << "katwalk-voicegen: " << error.what() << '\n';

        return 1;
    }
}
