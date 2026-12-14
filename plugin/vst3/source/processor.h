// The audio side of the plugin (the component the host runs on its audio thread). What it
// does with each block is the core's (crates/plugin-core): this is the VST 3 side of it,
// the buses, the two parameters and the saved state.

#pragma once

#include "gachi_plugin_core.h"
#include "public.sdk/source/vst/vstaudioeffect.h"

#include <atomic>

namespace gachi {

class Processor : public Steinberg::Vst::AudioEffect
{
public:
	Processor ();
	~Processor () override;

	static Steinberg::FUnknown* createInstance (void*)
	{
		return static_cast<Steinberg::Vst::IAudioProcessor*> (new Processor);
	}

	Steinberg::tresult PLUGIN_API initialize (Steinberg::FUnknown* context) override;
	Steinberg::tresult PLUGIN_API terminate () override;
	Steinberg::tresult PLUGIN_API setActive (Steinberg::TBool state) override;
	Steinberg::tresult PLUGIN_API getBusInfo (Steinberg::Vst::MediaType type,
	                                          Steinberg::Vst::BusDirection dir,
	                                          Steinberg::int32 index,
	                                          Steinberg::Vst::BusInfo& bus) override;
	Steinberg::tresult PLUGIN_API setBusArrangements (Steinberg::Vst::SpeakerArrangement* inputs,
	                                                  Steinberg::int32 numIns,
	                                                  Steinberg::Vst::SpeakerArrangement* outputs,
	                                                  Steinberg::int32 numOuts) override;
	Steinberg::tresult PLUGIN_API setupProcessing (Steinberg::Vst::ProcessSetup& setup) override;
	Steinberg::uint32 PLUGIN_API getLatencySamples () override { return 0; }
	Steinberg::uint32 PLUGIN_API getTailSamples () override;
	Steinberg::tresult PLUGIN_API process (Steinberg::Vst::ProcessData& data) override;
	Steinberg::tresult PLUGIN_API setState (Steinberg::IBStream* state) override;
	Steinberg::tresult PLUGIN_API getState (Steinberg::IBStream* state) override;

private:
	void readParameters (Steinberg::Vst::IParameterChanges* changes);

	GachiCore* core;
	std::atomic<bool> bypass {false};
	std::atomic<bool> own {true};
};

} // namespace gachi
