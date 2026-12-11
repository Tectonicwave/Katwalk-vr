#include "tools.hpp"
#include <exception>
#include <iostream>
#include <string>

int main(int argc, char** argv) {
    if (argc < 2 || std::string(argv[1]) == "--help" || std::string(argv[1]) == "-h") {
        std::cout << "Usage: katwalk-tools <command> [options]\n"
                     "Commands: configure, sleep, harness-capture, vibration-test, self-test\n"
                     "Use the command's --help for details.\n";

        return argc < 2 ? 1 : 0;
    }

    try {
        return kat::run_tool(argv[1], argc - 1, argv + 1);
    } catch (const std::exception& error) {
        std::cerr << "katwalk-tools: " << error.what() << '\n';

        return 1;
    }
}
