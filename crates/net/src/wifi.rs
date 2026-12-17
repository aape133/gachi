//! Quieter Wi-Fi while in a room: Windows' background scan for other networks off, and its
//! streaming mode on, for every connected Wi-Fi card.
//!
//! A background scan takes the card off our channel for tens of ms at a time. Measured on
//! a Wi-Fi 6E card (`examples/wifi_stall.rs`, 12 min per setting): pings later than 10 ms
//! 487 → 117, p99.9 11.8 → 5.6 ms, no more multi-second shaky stretches. Those are what make
//! the automatic jitter buffer grow. Stalls over 50 ms (other causes) stay as they were.
//!
//! Both settings belong to our WLAN handle: Windows puts them back as soon as it is closed
//! (on drop, or if the app ends in any way). No administrator rights needed. While on, the
//! list of nearby networks refreshes less often. A card connected later (a dongle plugged
//! in, a card that dropped and came back) is quieted by [`QuietWifi::refresh`].

/// Holds the settings while alive.
pub struct QuietWifi {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
    /// Wi-Fi cards it applied to
    pub cards: usize,
    /// cards not to ask again: the background scan was refused, or cannot be read back
    /// (asked every time, a card would be set every time)
    #[cfg(windows)]
    leave: Vec<CardId>,
}

/// A Wi-Fi card's interface GUID (windows-sys's own cannot be compared).
#[cfg(windows)]
type CardId = (u32, u16, u16, [u8; 8]);

// SAFETY: a WLAN client handle may be used and closed from any thread.
unsafe impl Send for QuietWifi {}
// SAFETY: as above; nothing of it is changed through a shared reference.
unsafe impl Sync for QuietWifi {}

impl QuietWifi {
    /// Turns it on for each connected Wi-Fi card; `None` when there is none (or no WLAN
    /// service, or Windows refused).
    #[cfg(windows)]
    pub fn start() -> Option<Self> {
        use windows_sys::Win32::NetworkManagement::WiFi::*;
        let mut ver = 0u32;
        let mut handle = std::ptr::null_mut();
        // SAFETY: out-pointers to locals; version 2 = Vista and later
        if unsafe { WlanOpenHandle(2, std::ptr::null(), &mut ver, &mut handle) } != 0 {
            return None;
        }
        // owns the handle from here: any early return closes it
        let mut quiet = Self {
            handle,
            cards: 0,
            leave: Vec::new(),
        };
        quiet.cards = quiet.apply()?;
        // hand over this same value (a copy of the handle would leave `quiet` to close it
        // here, and Windows would undo both settings at once)
        (quiet.cards > 0).then_some(quiet)
    }

    /// Quiets the Wi-Fi cards connected since: a card that dropped and came back (it may
    /// come back with Windows' settings), one plugged in. Gives how many it quieted.
    #[cfg(windows)]
    pub fn refresh(&mut self) -> usize {
        let n = self.apply().unwrap_or(0);
        self.cards += n;
        n
    }

    /// Every connected card that this handle sees with the background scan on (all, the
    /// first time): scan off and streaming mode on. Gives how many took either; `None` when
    /// the cards cannot be listed.
    #[cfg(windows)]
    fn apply(&mut self) -> Option<usize> {
        use windows_sys::Win32::NetworkManagement::WiFi::*;
        let handle = self.handle;
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        // SAFETY: the handle is open; the list is freed below
        if unsafe { WlanEnumInterfaces(handle, std::ptr::null(), &mut list) } != 0 || list.is_null()
        {
            return None;
        }
        let mut cards = 0;
        // SAFETY: the list holds dwNumberOfItems entries
        let items = unsafe {
            std::slice::from_raw_parts(
                (*list).InterfaceInfo.as_ptr(),
                (*list).dwNumberOfItems as usize,
            )
        };
        for i in items
            .iter()
            .filter(|i| i.isState == wlan_interface_state_connected)
        {
            let g = &i.InterfaceGuid;
            let id = (g.data1, g.data2, g.data3, g.data4);
            if self.leave.contains(&id) {
                continue;
            }
            // (as this handle sees it: Windows answers per handle)
            let scan = query_bool(handle, g, wlan_intf_opcode_background_scan_enabled);
            if scan == Some(false) {
                continue;
            }
            let set = |opcode, on: bool| {
                let v = on as i32;
                // SAFETY: a BOOL-sized value for a BOOL opcode, on an interface of this handle
                unsafe {
                    WlanSetInterface(
                        handle,
                        g,
                        opcode,
                        4,
                        &v as *const i32 as *const _,
                        std::ptr::null(),
                    ) == 0
                }
            };
            let scan_off = set(wlan_intf_opcode_background_scan_enabled, false);
            let streaming = set(wlan_intf_opcode_media_streaming_mode, true);
            if scan_off || streaming {
                cards += 1;
            }
            if !scan_off || scan.is_none() {
                self.leave.push(id);
            }
            tracing::debug!(scan_off, streaming, "Wi-Fi card quieted");
        }
        // SAFETY: allocated by WlanEnumInterfaces
        unsafe { WlanFreeMemory(list as *const _) };
        Some(cards)
    }

    #[cfg(not(windows))]
    pub fn start() -> Option<Self> {
        None
    }

    #[cfg(not(windows))]
    pub fn refresh(&mut self) -> usize {
        0
    }
}

/// A BOOL setting of a Wi-Fi card as handle `h` sees it.
#[cfg(windows)]
fn query_bool(
    h: windows_sys::Win32::Foundation::HANDLE,
    card: &windows_sys::core::GUID,
    opcode: windows_sys::Win32::NetworkManagement::WiFi::WLAN_INTF_OPCODE,
) -> Option<bool> {
    use windows_sys::Win32::NetworkManagement::WiFi::*;
    let (mut size, mut data) = (0u32, std::ptr::null_mut());
    // SAFETY: a query with out-pointers to locals on an open handle; what it allocates is
    // freed here
    unsafe {
        let r = WlanQueryInterface(
            h,
            card,
            opcode,
            std::ptr::null(),
            &mut size,
            &mut data,
            std::ptr::null_mut(),
        );
        if r != 0 || data.is_null() {
            return None;
        }
        let on = (size >= 4).then(|| *(data as *const i32) != 0);
        WlanFreeMemory(data);
        on
    }
}

impl Drop for QuietWifi {
    fn drop(&mut self) {
        #[cfg(windows)]
        // SAFETY: opened in `start`, closed once; Windows restores both settings
        unsafe {
            windows_sys::Win32::NetworkManagement::WiFi::WlanCloseHandle(
                self.handle,
                std::ptr::null(),
            );
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_sys::Win32::NetworkManagement::WiFi::*;

    /// The first connected card handle `h` lists.
    fn first_card(h: windows_sys::Win32::Foundation::HANDLE) -> Option<windows_sys::core::GUID> {
        // SAFETY: a plain WLAN list with an out-pointer to a local, freed here
        unsafe {
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
            if WlanEnumInterfaces(h, std::ptr::null(), &mut list) != 0 || list.is_null() {
                return None;
            }
            let items = std::slice::from_raw_parts(
                (*list).InterfaceInfo.as_ptr(),
                (*list).dwNumberOfItems as usize,
            );
            let card = items
                .iter()
                .find(|i| i.isState == wlan_interface_state_connected)
                .map(|i| i.InterfaceGuid);
            WlanFreeMemory(list as *const _);
            card
        }
    }

    /// Background scan of the first connected card as handle `h` sees it, or (`None`) as a
    /// fresh handle does. Windows answers per handle: another program's handle keeps seeing
    /// its own (default) value while ours has it off.
    fn scan_on(through: Option<&QuietWifi>) -> Option<bool> {
        let h = match through {
            Some(q) => q.handle,
            None => {
                let (mut ver, mut h) = (0u32, std::ptr::null_mut());
                // SAFETY: out-pointers to locals; a handle opened here is closed below
                if unsafe { WlanOpenHandle(2, std::ptr::null(), &mut ver, &mut h) } != 0 {
                    return None;
                }
                h
            }
        };
        let out =
            first_card(h).and_then(|c| query_bool(h, &c, wlan_intf_opcode_background_scan_enabled));
        if through.is_none() {
            // SAFETY: opened above
            unsafe { WlanCloseHandle(h, std::ptr::null()) };
        }
        out
    }

    /// The tests set the same card: one at a time. (Side by side, one read "as before"
    /// while the other held the card quiet, and failed once that one let go. Seen on the
    /// first day the tests ran on a PC with Wi-Fi connected.)
    static CARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn quiet_while_held_and_back_after() {
        let _alone = CARD.lock().unwrap_or_else(|e| e.into_inner());
        let before = scan_on(None);
        let Some(q) = QuietWifi::start() else {
            assert!(before.is_none(), "a connected card, but nothing was set");
            println!("no connected Wi-Fi card here: nothing to check");
            return;
        };
        assert!(q.cards >= 1);
        assert_eq!(
            scan_on(Some(&q)),
            Some(false),
            "background scan off while held"
        );
        drop(q);
        assert_eq!(scan_on(None), before, "back as before once let go");
    }

    /// A card that comes back with the scan on (as after it dropped) is quieted again, and
    /// one that is quiet is left alone.
    #[test]
    fn a_card_back_with_the_scan_on_is_quieted_again() {
        let _alone = CARD.lock().unwrap_or_else(|e| e.into_inner());
        let Some(mut q) = QuietWifi::start() else {
            println!("no connected Wi-Fi card here: nothing to check");
            return;
        };
        assert_eq!(q.refresh(), 0, "nothing changed");
        let card = first_card(q.handle).expect("a connected card");
        let on = 1i32;
        // SAFETY: a BOOL-sized value for a BOOL opcode, on an interface of this handle
        let r = unsafe {
            WlanSetInterface(
                q.handle,
                &card,
                wlan_intf_opcode_background_scan_enabled,
                4,
                &on as *const i32 as *const _,
                std::ptr::null(),
            )
        };
        assert_eq!(r, 0);
        assert_eq!(scan_on(Some(&q)), Some(true));
        assert_eq!(q.refresh(), 1);
        assert_eq!(scan_on(Some(&q)), Some(false));
        assert_eq!(q.refresh(), 0);
    }
}
