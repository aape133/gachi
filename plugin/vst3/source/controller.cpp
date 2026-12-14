#include "controller.h"

#include "ids.h"
#include "state.h"

#include "pluginterfaces/base/ustring.h"

#include <string>

using namespace Steinberg;
using namespace Steinberg::Vst;

namespace gachi {

tresult PLUGIN_API Controller::initialize (FUnknown* context)
{
	tresult result = EditController::initialize (context);
	if (result != kResultOk)
		return result;
	// two switches (one step each): the host's bypass button, and your sound on or off
	parameters.addParameter (STR16 ("Bypass"), nullptr, 1, 0.,
	                         ParameterInfo::kCanAutomate | ParameterInfo::kIsBypass, kBypass,
	                         kRootUnitId, STR16 ("Bypass"));
	parameters.addParameter (STR16 ("My sound"), nullptr, 1, 1., ParameterInfo::kCanAutomate,
	                         kOwn, kRootUnitId, STR16 ("Mine"));
	return kResultOk;
}

tresult PLUGIN_API Controller::setComponentState (IBStream* state)
{
	State s;
	if (readState (state, s))
	{
		setParamNormalized (kBypass, s.bypass ? 1. : 0.);
		setParamNormalized (kOwn, s.own ? 1. : 0.);
	}
	return kResultOk;
}

tresult PLUGIN_API Controller::getParamStringByValue (ParamID id, ParamValue value,
                                                      String128 string)
{
	const char* text = nullptr;
	bool on = value >= 0.5;
	switch (id)
	{
		case kBypass: text = on ? "Bypassed" : "On"; break;
		case kOwn: text = on ? "On" : "Off"; break;
		default: return kInvalidArgument;
	}
	if (string == nullptr)
		return kInvalidArgument;
	UString (string, 128).fromAscii (text);
	return kResultOk;
}

tresult PLUGIN_API Controller::getParamValueByString (ParamID id, TChar* string,
                                                      ParamValue& value)
{
	if ((id != kBypass && id != kOwn) || string == nullptr || isMissing (&value))
		return kInvalidArgument;
	// (a String128 at most: no reading past it when the host left out the end mark)
	std::string text;
	for (int i = 0; i < 128 && string[i] != 0; ++i)
	{
		TChar c = string[i];
		if (c == ' ' || c == '\t')
			continue;
		text += c < 128 ? static_cast<char> (c >= 'A' && c <= 'Z' ? c - 'A' + 'a' : c) : '?';
	}
	// what getParamStringByValue shows reads back as that value ("On" is the bypass off)
	if (id == kBypass)
	{
		if (text == "bypassed" || text == "1")
			value = 1.;
		else if (text == "on" || text == "0")
			value = 0.;
		else
			return kInvalidArgument;
	}
	else
	{
		if (text == "on" || text == "1")
			value = 1.;
		else if (text == "off" || text == "0")
			value = 0.;
		else
			return kInvalidArgument;
	}
	return kResultOk;
}

} // namespace gachi
