# The gachi VST 3 plugin, built with Steinberg's VST 3 SDK (MIT licence). The plugin's own
# work is the Rust core (crates/plugin-core), linked as a static library; this is the VST 3
# side around it. Built by plugin/build.py, which fetches the SDK, builds the core with cargo
# and runs this:
#
#   cmake -S plugin/vst3 -B target/vst3-build -DGACHI_VERSION=x.y.z -DGACHI_CORE_LIB=<path>
#   cmake --build target/vst3-build --config Release
#
# The SDK builds the bundle (gachi.vst3 with its moduleinfo.json), then runs its validator on
# it: a plugin that fails Steinberg's tests does not build.

cmake_minimum_required(VERSION 3.25.0)

set(vst3sdk_SOURCE_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../vendor/vst3sdk"
    CACHE PATH "Steinberg's VST 3 SDK (scripts/fetch_vst3_sdk.py)")
set(GACHI_VERSION "" CACHE STRING "the plugin's version (the app's)")
set(GACHI_CORE_LIB "" CACHE FILEPATH "the plugin core's static library (cargo build -p gachi-plugin-core --release)")

if(NOT EXISTS "${vst3sdk_SOURCE_DIR}/CMakeLists.txt")
    message(FATAL_ERROR "No VST 3 SDK in ${vst3sdk_SOURCE_DIR}: run python scripts/fetch_vst3_sdk.py")
endif()
if(GACHI_VERSION STREQUAL "" OR NOT EXISTS "${GACHI_CORE_LIB}")
    message(FATAL_ERROR "Set GACHI_VERSION and GACHI_CORE_LIB (plugin/build.py does)")
endif()

project(gachi-vst3 VERSION ${GACHI_VERSION} LANGUAGES C CXX)

# only what the plugin needs of the SDK: no examples, no VSTGUI (no editor), and never a link
# into the system's VST3 folder (that is the player's to install)
set(SMTG_ENABLE_VST3_PLUGIN_EXAMPLES OFF)
set(SMTG_ENABLE_VST3_HOSTING_EXAMPLES OFF)
set(SMTG_ENABLE_VSTGUI_SUPPORT OFF)
set(SMTG_CREATE_PLUGIN_LINK OFF)
set(SMTG_RUN_VST_VALIDATOR ON)
set(SMTG_CREATE_MODULE_INFO ON)
# The C runtime linked into the plugin (/MT; plugin/build.py builds the Rust core to match).
# The plugin then loads on a PC without the Visual C++ Redistributable, and has none of the
# runtime DLL imports that 0.12.0's had when Bitdefender's heuristics flagged it.
set(SMTG_USE_STATIC_CRT ON)

add_subdirectory(${vst3sdk_SOURCE_DIR} ${PROJECT_BINARY_DIR}/vst3sdk)
smtg_enable_vst3_sdk()

configure_file(source/version.h.in ${CMAKE_CURRENT_BINARY_DIR}/version.h @ONLY)

smtg_add_vst3plugin(gachi
    source/controller.cpp
    source/controller.h
    source/factory.cpp
    source/ids.h
    source/processor.cpp
    source/processor.h
    source/state.h
    ${CMAKE_CURRENT_BINARY_DIR}/version.h
)

target_include_directories(gachi
    PRIVATE
        ${CMAKE_CURRENT_BINARY_DIR}
        ${CMAKE_CURRENT_SOURCE_DIR}/../../crates/plugin-core/include
)
target_link_libraries(gachi PRIVATE sdk "${GACHI_CORE_LIB}")

if(SMTG_WIN)
    # what Rust's standard library needs from Windows (cargo rustc -- --print native-static-libs)
    target_link_libraries(gachi PRIVATE kernel32 ntdll userenv ws2_32 dbghelp synchronization)
    # (the SDK links with debug information, which turns these off: without them all of
    # Rust's standard library came along, unused, and the plugin was six times its size.
    # The debug file is named in the plugin by its name only, not the folder it was built in)
    target_link_options(gachi PRIVATE $<$<CONFIG:Release>:/OPT:REF> $<$<CONFIG:Release>:/OPT:ICF>
        "$<$<CONFIG:Release>:/PDBALTPATH:$<TARGET_PDB_FILE_NAME:gachi>>")
    target_sources(gachi PRIVATE resource/version.rc)
elseif(SMTG_MAC)
    # Not built yet: the bundle's Info.plist, and what Rust's standard library needs on macOS.
    # The bridge has no macOS part yet either (crates/bridge/src/os): until it does, the
    # plugin builds and passes the sound through.
    smtg_target_set_bundle(gachi
        BUNDLE_IDENTIFIER band.gachi.vst3
        COMPANY_NAME "gachi"
    )
    target_link_libraries(gachi PRIVATE "-framework CoreFoundation" "-framework Security" System c m)
endif()
