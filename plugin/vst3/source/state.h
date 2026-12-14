// What a project saves of the plugin: [bypass, my sound], one byte each (the same two bytes
// as before the plugin was built with Steinberg's SDK, so projects keep their settings).

#pragma once

#include "pluginterfaces/base/ibstream.h"

namespace gachi {

struct State
{
	bool bypass = false;
	bool own = true;
};

inline bool readState (Steinberg::IBStream* stream, State& state)
{
	if (stream == nullptr)
		return false;
	Steinberg::uint8 bytes[2] = {0, 1};
	Steinberg::int32 read = 0;
	if (stream->read (bytes, 2, &read) != Steinberg::kResultOk || read != 2)
		return false;
	state.bypass = bytes[0] != 0;
	state.own = bytes[1] != 0;
	return true;
}

inline Steinberg::tresult writeState (Steinberg::IBStream* stream, const State& state)
{
	if (stream == nullptr)
		return Steinberg::kResultFalse;
	Steinberg::uint8 bytes[2] = {static_cast<Steinberg::uint8> (state.bypass),
	                             static_cast<Steinberg::uint8> (state.own)};
	Steinberg::int32 written = 0;
	return stream->write (bytes, 2, &written);
}

// Whether a host handed a null pointer where the interface takes a reference (no host
// should; one that does gets an error, not a crash). Read through a volatile so the
// compiler cannot assume a reference is never null and drop the check.
inline bool isMissing (const void* p)
{
	const void* volatile at = p;
	return at == nullptr;
}

} // namespace gachi
