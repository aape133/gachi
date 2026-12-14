// The parameter side of the plugin (what the host shows and automates): "Bypass" and "My
// sound". No editor: the host shows its own generic one with the two switches.

#pragma once

#include "public.sdk/source/vst/vsteditcontroller.h"

namespace gachi {

class Controller : public Steinberg::Vst::EditController
{
public:
	static Steinberg::FUnknown* createInstance (void*)
	{
		return static_cast<Steinberg::Vst::IEditController*> (new Controller);
	}

	Steinberg::tresult PLUGIN_API initialize (Steinberg::FUnknown* context) override;
	Steinberg::tresult PLUGIN_API setComponentState (Steinberg::IBStream* state) override;
	Steinberg::tresult PLUGIN_API getParamStringByValue (Steinberg::Vst::ParamID id,
	                                                     Steinberg::Vst::ParamValue value,
	                                                     Steinberg::Vst::String128 string) override;
	Steinberg::tresult PLUGIN_API getParamValueByString (Steinberg::Vst::ParamID id,
	                                                     Steinberg::Vst::TChar* string,
	                                                     Steinberg::Vst::ParamValue& value) override;
	Steinberg::IPlugView* PLUGIN_API createView (Steinberg::FIDString) override { return nullptr; }
};

} // namespace gachi
