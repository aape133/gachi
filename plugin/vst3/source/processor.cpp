#include "processor.h"

#include "ids.h"
#include "state.h"

#include "pluginterfaces/vst/ivstparameterchanges.h"

using namespace Steinberg;
using namespace Steinberg::Vst;

namespace gachi {

Processor::Processor () : core (gachi_core_new ())
{
	setControllerClass (kControllerUID);
}

Processor::~Processor ()
{
	gachi_core_free (core);
}

tresult PLUGIN_API Processor::initialize (FUnknown* context)
{
	tresult result = AudioEffect::initialize (context);
	if (result != kResultOk)
		return result;
	if (core == nullptr)
		return kOutOfMemory;
	// stereo by default; a mono track may ask for mono in (see setBusArrangements)
	addAudioInput (STR16 ("Input"), SpeakerArr::kStereo);
	addAudioOutput (STR16 ("Output"), SpeakerArr::kStereo);
	return kResultOk;
}

tresult PLUGIN_API Processor::terminate ()
{
	gachi_core_set_active (core, false);
	return AudioEffect::terminate ();
}

tresult PLUGIN_API Processor::setActive (TBool state)
{
	// activated: look for the gachi app; deactivated (a sample rate change, the project
	// closing): let go of the bridge at once, not after the core's next look
	gachi_core_set_active (core, state != 0);
	return AudioEffect::setActive (state);
}

tresult PLUGIN_API Processor::getBusInfo (MediaType type, BusDirection dir, int32 index,
                                          BusInfo& bus)
{
	if (isMissing (&bus))
		return kInvalidArgument;
	return AudioEffect::getBusInfo (type, dir, index, bus);
}

tresult PLUGIN_API Processor::setBusArrangements (SpeakerArrangement* inputs, int32 numIns,
                                                  SpeakerArrangement* outputs, int32 numOuts)
{
	if (numIns != 1 || numOuts != 1 || inputs == nullptr || outputs == nullptr)
		return kResultFalse;
	// stereo, or mono in (a mono track: a microphone, a guitar) with a mono or stereo
	// output. Some hosts refuse to insert a stereo-only plugin on a mono track.
	auto width = [] (SpeakerArrangement a) {
		return a == SpeakerArr::kStereo ? 2 : a == SpeakerArr::kMono ? 1 : 0;
	};
	int in = width (inputs[0]), out = width (outputs[0]);
	if (in == 0 || out == 0 || in > out)
		return kResultFalse;
	getAudioInput (0)->setArrangement (inputs[0]);
	getAudioOutput (0)->setArrangement (outputs[0]);
	return kResultTrue;
}

tresult PLUGIN_API Processor::setupProcessing (ProcessSetup& setup)
{
	if (isMissing (&setup))
		return kInvalidArgument;
	// buffers are made here, never on the audio thread
	gachi_core_setup (core, setup.sampleRate, setup.maxSamplesPerBlock);
	return AudioEffect::setupProcessing (setup);
}

uint32 PLUGIN_API Processor::getTailSamples ()
{
	// "never ends": the host keeps calling us during silence (else it may stop processing
	// a silent track, and the others' sound would stop with it)
	return kInfiniteTail;
}

void Processor::readParameters (IParameterChanges* changes)
{
	if (changes == nullptr)
		return;
	// the last value of each parameter in this block
	for (int32 i = 0, count = changes->getParameterCount (); i < count; ++i)
	{
		IParamValueQueue* queue = changes->getParameterData (i);
		if (queue == nullptr)
			continue;
		int32 points = queue->getPointCount ();
		if (points <= 0)
			continue;
		int32 offset = 0;
		ParamValue value = 0;
		if (queue->getPoint (points - 1, offset, value) != kResultTrue)
			continue;
		switch (queue->getParameterId ())
		{
			case kBypass: bypass = value >= 0.5; break;
			case kOwn: own = value >= 0.5; break;
			default: break;
		}
	}
}

// The output's silence flags (one bit per channel) when the input went through as it was: as
// silent as the input, channel by channel, the way the core passed it (the first two input
// channels: a mono one to every output channel, a stereo one each side to its own, or both
// mixed into a mono output). A stereo track with sound on one side only must not have that
// side called silent: a host or a plugin further down may skip a channel flagged so.
static uint64 passedSilence (const AudioBusBuffers& in, int32 outChannels)
{
	int32 inChannels = in.numChannels < 1 ? 1 : in.numChannels > 2 ? 2 : in.numChannels;
	uint64 everyIn = (uint64 (1) << inChannels) - 1;
	uint64 everyOut = (uint64 (1) << outChannels) - 1;
	if (inChannels == outChannels)
		return in.silenceFlags & everyOut;
	return (in.silenceFlags & everyIn) == everyIn ? everyOut : 0;
}

tresult PLUGIN_API Processor::process (ProcessData& data)
{
	if (isMissing (&data))
		return kInvalidArgument;
	// 32-bit float only (canProcessSampleSize); a host that sends 64-bit anyway would have
	// us read its doubles as floats
	if (data.symbolicSampleSize != kSample32)
		return kResultFalse;
	readParameters (data.inputParameterChanges);
	if (data.numInputs < 1 || data.numOutputs < 1 || data.inputs == nullptr ||
	    data.outputs == nullptr)
		return kResultOk;
	AudioBusBuffers& in = data.inputs[0];
	AudioBusBuffers& out = data.outputs[0];
	int32 outcome = gachi_core_process (core, in.channelBuffers32, in.numChannels,
	                                    out.channelBuffers32, out.numChannels, data.numSamples,
	                                    // (not live: rendered, or ahead of time by a host
	                                    // that does so anyway; see getPrefetchableSupport)
	                                    data.processMode == kOffline ||
	                                        data.processMode == kPrefetch,
	                                    bypass, own);
	int32 channels = out.numChannels < 0 ? 0 : out.numChannels > 2 ? 2 : out.numChannels;
	switch (outcome)
	{
		case GACHI_PASSED:
			out.silenceFlags = passedSilence (in, channels);
			return kResultOk;
		case GACHI_MIXED:
			// the others' sound is in it even when the input was silent: a host that skips
			// silent buffers further down must not skip this one
			out.silenceFlags = 0;
			return kResultOk;
		case GACHI_UNTOUCHED: return kResultOk;
		default: return kResultFalse;
	}
}

tresult PLUGIN_API Processor::setState (IBStream* state)
{
	State s;
	if (readState (state, s))
	{
		bypass = s.bypass;
		own = s.own;
	}
	return kResultOk;
}

tresult PLUGIN_API Processor::getState (IBStream* state)
{
	return writeState (state, {bypass.load (), own.load ()});
}

} // namespace gachi
