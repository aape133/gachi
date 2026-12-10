//! The parameter side of the plugin (what the host shows and automates).

use super::*;

/* ───────────────────────── controller (parameters, no editor) ───────────────────────── */

pub(super) struct Controller {
    pub(super) bypass: Cell<f64>,
    pub(super) own: Cell<f64>,
}

impl Class for Controller {
    type Interfaces = (IEditController,);
}

impl Controller {
    pub(super) const CID: TUID = uid(0x6A3C_1E52, 0x8F0B_4D7A, 0x9C21_5B7E, 0x0A61_C0DF);

    pub(super) fn new() -> Self {
        Self {
            bypass: Cell::new(0.0),
            own: Cell::new(1.0),
        }
    }

    pub(super) fn cell(&self, id: u32) -> Option<&Cell<f64>> {
        match id {
            P_BYPASS => Some(&self.bypass),
            P_OWN => Some(&self.own),
            _ => None,
        }
    }
}

impl IPluginBaseTrait for Controller {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IEditControllerTrait for Controller {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        if let Some((bypass, own)) = read_state(state) {
            self.bypass.set(bypass as u8 as f64);
            self.own.set(own as u8 as f64);
        }
        kResultOk
    }

    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }

    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }

    unsafe fn getParameterCount(&self) -> i32 {
        2
    }

    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        let Some(info) = info.as_mut() else {
            return kInvalidArgument;
        };
        let (id, title, short, default, flags) = match index {
            0 => (
                P_BYPASS,
                "Bypass",
                "Bypass",
                0.0,
                ParameterInfo_::ParameterFlags_::kIsBypass
                    | ParameterInfo_::ParameterFlags_::kCanAutomate,
            ),
            1 => (
                P_OWN,
                "My sound",
                "Mine",
                1.0,
                ParameterInfo_::ParameterFlags_::kCanAutomate,
            ),
            _ => return kInvalidArgument,
        };
        info.id = id;
        copy_wstring(title, &mut info.title);
        copy_wstring(short, &mut info.shortTitle);
        copy_wstring("", &mut info.units);
        info.stepCount = 1;
        info.defaultNormalizedValue = default;
        info.unitId = 0;
        info.flags = flags;
        kResultOk
    }

    unsafe fn getParamStringByValue(&self, id: u32, value: f64, string: *mut String128) -> tresult {
        let text = match (id, value >= 0.5) {
            (P_BYPASS, true) => "Bypassed",
            (P_BYPASS, false) => "On",
            (P_OWN, true) => "On",
            (P_OWN, false) => "Off",
            _ => return kInvalidArgument,
        };
        let Some(string) = string.as_mut() else {
            return kInvalidArgument;
        };
        copy_wstring(text, string);
        kResultOk
    }

    unsafe fn getParamValueByString(
        &self,
        id: u32,
        string: *mut TChar,
        value: *mut f64,
    ) -> tresult {
        if self.cell(id).is_none() || string.is_null() || value.is_null() {
            return kInvalidArgument;
        }
        // (a String128 at most: no reading past it when the host left out the end mark)
        let mut len = 0;
        while len < 128 && *string.add(len) != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(slice::from_raw_parts(string as *const u16, len))
            .to_lowercase();
        *value = match text.trim() {
            "on" | "1" | "bypassed" => 1.0,
            "off" | "0" => 0.0,
            _ => return kInvalidArgument,
        };
        kResultOk
    }

    unsafe fn normalizedParamToPlain(&self, _id: u32, value: f64) -> f64 {
        value
    }

    unsafe fn plainParamToNormalized(&self, _id: u32, plain: f64) -> f64 {
        plain
    }

    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        self.cell(id).map_or(0.0, Cell::get)
    }

    unsafe fn setParamNormalized(&self, id: u32, value: f64) -> tresult {
        match self.cell(id) {
            Some(c) => {
                c.set(value.clamp(0.0, 1.0));
                kResultOk
            }
            None => kInvalidArgument,
        }
    }

    unsafe fn setComponentHandler(&self, _handler: *mut IComponentHandler) -> tresult {
        kResultOk
    }

    unsafe fn createView(&self, _name: *const c_char) -> *mut IPlugView {
        ptr::null_mut() // no editor: the DAW's generic one shows the two switches
    }
}
