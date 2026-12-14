// The plugin's identity: the class ids hosts save in projects (never to change: a project
// saved with the plugin finds it again by them), and the parameter ids automation is saved
// under.

#pragma once

#include "pluginterfaces/base/funknown.h"
#include "pluginterfaces/vst/vsttypes.h"

namespace gachi {

// (the same ids the plugin had before it was built with Steinberg's SDK)
static DECLARE_UID (kProcessorUID, 0x6A3C1E52, 0x8F0B4D7A, 0x9C215B7E, 0x0A61C0DE);
static DECLARE_UID (kControllerUID, 0x6A3C1E52, 0x8F0B4D7A, 0x9C215B7E, 0x0A61C0DF);

constexpr const char* kName = "gachi";
constexpr const char* kVendor = "gachi";

// The DAW's bypass button: plain pass-through, nothing sent.
constexpr Steinberg::Vst::ParamID kBypass = 0;
// "My sound": your sound in the plugin's output, or not (off when you listen to the
// interface's direct monitoring instead).
constexpr Steinberg::Vst::ParamID kOwn = 1;

} // namespace gachi
