# synap-luau-check：把官方 Luau 静态分析器包成一个只读标准输入的本机小工具。
# 只给写插件的人用；节点、客户端和运行时都不链接它。
#
#   cmake -S tools/luau-check -B tools/luau-check/build -DCMAKE_BUILD_TYPE=Release
#   cmake --build tools/luau-check/build --target synap-luau-check --parallel
#
# 版本必须和 mlua 带的 VM 相同（Cargo.lock 里 luau0-src 的 +luauNNN），有测试守着。
# 升级时两边一起改，并更新下面的校验和。
cmake_minimum_required(VERSION 3.24)
project(synap-luau-check LANGUAGES C CXX)

set(SYNAP_LUAU_VERSION 0.748)
set(SYNAP_LUAU_SHA256 810b13d1480a7a2efa66fe356d7e551d2ba3548823a69a4df5a6597f2beb35e5)

if(NOT CMAKE_BUILD_TYPE AND NOT CMAKE_CONFIGURATION_TYPES)
  set(CMAKE_BUILD_TYPE Release)
endif()

set(LUAU_BUILD_CLI OFF CACHE BOOL "" FORCE)
set(LUAU_BUILD_TESTS OFF CACHE BOOL "" FORCE)

include(FetchContent)
FetchContent_Declare(luau
  URL "https://github.com/luau-lang/luau/archive/refs/tags/${SYNAP_LUAU_VERSION}.tar.gz"
  URL_HASH "SHA256=${SYNAP_LUAU_SHA256}"
  EXCLUDE_FROM_ALL
)
FetchContent_MakeAvailable(luau)

add_executable(synap-luau-check main.cpp)
target_compile_features(synap-luau-check PRIVATE cxx_std_17)
target_compile_definitions(synap-luau-check PRIVATE "SYNAP_LUAU_VERSION=\"${SYNAP_LUAU_VERSION}\"")
target_link_libraries(synap-luau-check PRIVATE Luau.Analysis)
install(TARGETS synap-luau-check RUNTIME DESTINATION bin)
