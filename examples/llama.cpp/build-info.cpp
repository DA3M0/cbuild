#include "build-info.h"

#include <cstdio>
#include <string>

int LLAMA_BUILD_NUMBER = 0;
char const * LLAMA_COMMIT = "cbuild-test";
char const * LLAMA_COMPILER = "cbuild/g++";
char const * LLAMA_BUILD_TARGET = "native";

int llama_build_number(void) {
    return LLAMA_BUILD_NUMBER;
}

const char * llama_commit(void) {
    return LLAMA_COMMIT;
}

const char * llama_compiler(void) {
    return LLAMA_COMPILER;
}

const char * llama_build_target(void) {
    return LLAMA_BUILD_TARGET;
}

const char * llama_build_info(void) {
    static std::string s;
    if (s.empty()) {
        char buffer[256];
        snprintf(buffer, sizeof(buffer), "%s (%d), compiler: %s, target: %s",
                 LLAMA_COMMIT, LLAMA_BUILD_NUMBER, LLAMA_COMPILER, LLAMA_BUILD_TARGET);
        s = buffer;
    }
    return s.c_str();
}

void llama_print_build_info(const char * prefix, FILE * fp) {
    if (fp == nullptr) {
        fp = stderr;
    }
    fprintf(fp, "%s: %s\n", prefix, llama_build_info());
}
