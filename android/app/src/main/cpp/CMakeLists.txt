cmake_minimum_required(VERSION 3.22)
project(devicebreeder_otg LANGUAGES C)

set(CMAKE_POSITION_INDEPENDENT_CODE ON)
set(PORT USER_DEFINED)
set(BUILD_SHARED_LIBS OFF)
add_subdirectory("${ESP_FLASHER_SOURCE}" esp-serial-flasher EXCLUDE_FROM_ALL)

add_library(devicebreeder_flasher SHARED flasher.c)
target_link_libraries(devicebreeder_flasher PRIVATE flasher)
target_compile_options(devicebreeder_flasher PRIVATE -Wall -Wextra -Werror)
target_compile_options(flasher PRIVATE -ffunction-sections -fdata-sections)
target_link_options(devicebreeder_flasher PRIVATE
    -Wl,--gc-sections -Wl,-z,max-page-size=16384 -Wl,-z,common-page-size=16384)
