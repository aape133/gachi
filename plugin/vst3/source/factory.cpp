// What the host asks first: which classes this plugin has, and one of each. Steinberg's
// compile-time factory, with the checks a careless host needs added on top.

#include "controller.h"
#include "ids.h"
#include "processor.h"
#include "version.h"

#include "pluginterfaces/vst/ivstaudioprocessor.h"
#include "pluginterfaces/vst/ivsteditcontroller.h"
#include "public.sdk/source/main/pluginfactory_constexpr.h"

using namespace Steinberg;

namespace gachi {
namespace {

struct FactoryData
{
	static constexpr PFactoryInfo factoryInfo = {kVendor, "", "", PFactoryInfo::kUnicode};

	static constexpr std::array<PluginFactoryDetail::ClassInfo2WithCreateFunc, 2> classInfos = {
	    PluginFactoryDetail::makeClassInfo2 (
	        kProcessorUID,
	        PClassInfo::kManyInstances, kVstAudioEffectClass, kName, 0, "Fx", kVendor,
	        GACHI_VERSION, kVstVersionString, Processor::createInstance),
	    PluginFactoryDetail::makeClassInfo2 (
	        kControllerUID,
	        PClassInfo::kManyInstances, kVstComponentControllerClass, kName, 0, "", kVendor,
	        GACHI_VERSION, kVstVersionString, Controller::createInstance),
	};
};

class Factory final : public PluginFactory<FactoryData>
{
public:
	tresult PLUGIN_API createInstance (FIDString cid, FIDString iid, void** obj) override
	{
		// (Steinberg's reads through all three unchecked)
		if (cid == nullptr || iid == nullptr || obj == nullptr)
			return kInvalidArgument;
		return PluginFactory<FactoryData>::createInstance (cid, iid, obj);
	}
};

} // namespace
} // namespace gachi

SMTG_EXPORT_SYMBOL Steinberg::IPluginFactory* PLUGIN_API GetPluginFactory ()
{
	static gachi::Factory factory;
	return &factory;
}
