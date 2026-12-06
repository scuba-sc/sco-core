# SPDX-License-Identifier: GPL-3.0-only
cmake_minimum_required(VERSION 3.21)
project(hello_c LANGUAGES C)

add_library(hello_c SHARED hello.c)
set(SCO_ABI2_INCLUDE_DIR "${CMAKE_CURRENT_SOURCE_DIR}" CACHE PATH "Directory containing sco_abi2.h")
target_include_directories(hello_c PRIVATE "${SCO_ABI2_INCLUDE_DIR}")
set_target_properties(hello_c PROPERTIES
    C_STANDARD 11
    C_STANDARD_REQUIRED YES
    C_EXTENSIONS NO
    MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>"
)
if(MSVC)
    target_compile_options(hello_c PRIVATE /W4)
endif()
