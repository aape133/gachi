# gachi features

[한국어](FEATURES.md) &nbsp;|&nbsp; **English** &nbsp;|&nbsp; [日本語](FEATURES_ja.md)

How things work in detail, beyond the [README](README_en.md). Settings apply as soon as you change them; the ones that don't are noted.

## Rooms

Join by code, link or QR, host handover, rooms on the same router

- Join with a 6-character code, an invite link or a QR code. The invite page shows in the visitor's browser language (한국어, English, 日本語).
- Rooms hold 2 to 16 people. Pick the size when you create one; the host can change it in the room.
- Rooms larger than 8 need everyone on 0.2.0 or later. Older versions can't join, and while one is in the room it can't grow past 8.
- More people means more upload (everyone sends to everyone directly). How much is under [Sound](#sound). From 9 people on, if you send 24-bit, the app suggests 16-bit once. It never switches by itself.
- Room password, room code on/off, and a new code (the old one stops working).
- The room code turns itself off 12 hours after it was turned on. The jam goes on, and the host can turn it on again.
- The host can remove people, and someone removed can't come back.
- When the host leaves, the next person takes over as host automatically.
- People on the same router (Wi-Fi or wired) see your room in a list on their home screen and can join without a code. Only while you host and the room code is on, and never on other networks. Turn it off with **Show nearby** in Settings → Network.
- If you stepped out of a room, click "Last room" on the home screen to go straight back in. It's remembered only while the app is open.
- The time at the top counts from when the room opened. Everyone sees the same, and it carries on when the host changes.

## Sound

ASIO®, uncompressed PCM, a jitter buffer that tunes itself

- ASIO input and output, uncompressed PCM (16-bit or 24-bit). 16-bit at first; switch to 24-bit in Settings. Nothing is compressed, so the codec delay is 0 ms.
- Your sound goes to each person separately, so the upload grows with the room. In stereo, 16-bit, with 64-sample packets, it's about 1.9 Mbps per person: about 13.6 Mbps in a room of 8 and about 29.2 Mbps in a room of 16. 24-bit takes about 1.4 times that. Next to Sound quality in Settings → Network you see the figure per person for your settings, and in a room the whole upload right now (including the second copies sent to people with loss).
- Change the sample rate and buffer size in the ASIO control panel (the Control panel button in Settings → Audio, or the maker's app). The app picks them up within seconds. With VST link they follow the DAW's audio settings.
- The packet size follows the device buffer automatically (split evenly above 64 samples). You can also pick 16 / 32 / 64 yourself. Smaller is faster but sends more packets, and going below the device buffer doesn't make it faster.
- The jitter buffer adjusts itself to the connection. Choose what to favor when the connection stalls now and then: Fast / Balanced / Steady. 'Fast' keeps the buffer small and fills stalls by patching the sound (low latency, possible short gaps). 'Steady' grows the buffer to prevent them (a little more latency, fewer gaps). On an even connection all three are the same.
- You can also set the jitter buffer by hand (Settings → Network → Advanced). Auto keeps each person at the smallest size without dropouts. Click the latency number on someone's card to adjust just theirs.
- Missing packets are filled by continuing the sound before them (alternating several cycles over a long gap, so it doesn't turn into a beep). Packets arriving in a bunch aren't dropped: the sound plays a touch faster to catch up.
- Everyone's sound card clock runs slightly differently; gachi evens that out so latency doesn't creep up and nothing drops out over a long session. It watches when packets arrive, not just how much is buffered, so latency doesn't swing.
- People on different sample rates (44.1 kHz and 48 kHz) hear each other, converted.
- Over a lossy connection, packets are sent twice. This turns on both for big bursts of loss and for small, frequent loss like Wi-Fi's.
- A limiter keeps many voices added together from clipping.

## Mixer

Volume, pan, mute and solo per person, input channel choice

- Volume, pan, mute (M) and solo (S) per person, and a master volume. The same in the mixer and list views.
- Meters and volumes share one scale (+6 to -∞ dB, widest near 0). Other people's meters show how loud they are in your ears, so moving a volume moves its meter.
- The number above a meter is its highest peak. Click it to clear.
- Your own volume tops out at 0 dB (so what you send doesn't clip). If you're quiet, raise the input gain knob above it (-24 to +24 dB).
- After one click, sliders also follow the mouse wheel (finer with Shift). Double-click resets to the default.
- Input gain, input channel choice (mono, stereo, a mic + stereo mix), monitoring your own sound. 'Mic + stereo' sends a mic together with a loopback (your PC's sound). Mic, monitor, input channel and master volume sit in the bottom row of the room.
- On devices with more than two outputs, pick the output pair (1/2, 3/4 …) the mix goes to. It's next to the master volume and in Settings → Audio, and changing it doesn't interrupt the sound. With VST® link the DAW decides the output.
- Meters per person and per input channel. When the sound hits full scale, the end of the meter shows red for a second.
- In **Channel signal** in Settings → Audio, make a sound and a bar rises on the channel the signal comes in on. Don't pick a loopback whose bar rises with the test tone: that channel carries this app's output (the others' sound) back in, and they would hear themselves. If that happens, the app tells you.
- On a big interface with dozens of inputs and outputs, every channel (up to the 256th) can be chosen, and each has its signal bar. In a long list, type a number or a name while it is open to go to that channel (43, say).

## Latency and connection

Where the latency comes from, at a glance

- Per person, where the latency comes from (their input, the network, the jitter buffer, your output).
- Connection path (IPv4 / IPv6), round trip, packet loss, wired / Wi-Fi, and the format of the sound they send (bits, sample rate, mono / stereo, packet size).
- The network check in Settings: whether direct connections are easy from where you are, and whether the router can open a port. With two routers in a row, or a provider that shares one public address among customers, it says that an opened port doesn't reach the outside. The network status on the home screen is the same check, and it is run again when the PC's network changes (another Wi-Fi, a cable pulled out, a VPN turned on).

## Connection

Direct connections, ports opened automatically, reconnecting after a drop

- Direct connections only. gachi tries LAN, public IPv4, IPv6 and VPN adapter addresses at once and keeps the most direct path.
- If the router has UPnP or NAT-PMP, the port is opened automatically.
- If the router has no UPnP or it's off, turn on **Fixed port** in Settings → Network → Advanced (24620 by default) and forward that **UDP** port to this PC's address on the router's admin page. Each PC on the same router needs a different number (when two PCs with the same number meet in a room, the room says so). Applies from the next room you enter. Behind company or school networks, or a carrier's shared address, forwarding isn't possible.
- If you don't want connections to go through a VPN or virtual adapter such as Tailscale, uncheck that adapter in the **Network adapters** list in Settings → Network → Advanced. gachi doesn't tell the room that adapter's address, and doesn't send or accept anything on a path Windows routes through it. Applies at once, in a room too. **Connection status** in Settings → Network is checked through the checked adapters only. A VPN that is off is listed too when its adapter stays in Windows, so you can uncheck it before turning it on. The list is read again every 3 seconds while you are looking at it, so a VPN you start after opening the settings shows up by itself; the refresh button beside the list reads it at once. When the adapter Windows would pick is unchecked and another checked adapter leads to the same place, gachi sends through that one: on a PC with a cable and Wi-Fi to the same router, unchecking the cable connects over Wi-Fi. The router's port isn't opened automatically then. With no other adapter that leads there, nothing connects that way.
- When the network changes (Wi-Fi ↔ wired, a new IP), connections are picked up again, and when your internet comes back after dropping, you're put back in the room automatically.
- When a direct connection to someone fails, the app says why and what helps (a mobile hotspot or company network, a network that blocks UDP, a PC firewall and so on).

## Security

End-to-end encryption, sealed join requests, a security check code

- Sound and chat are end-to-end encrypted (a key exchange combining X25519 and ML-KEM-768; AES-256-GCM or ChaCha20-Poly1305).
- The key exchange uses post-quantum cryptography (ML-KEM-768, FIPS 203) together with X25519. Someone who records the packets now and tries a quantum computer on them later still can't open the sound and chat. The key is safe as long as either of the two holds. Click the latency number on someone's card and the Security row shows `ML-KEM-768` too.
- With someone on 0.10 or earlier, the connection uses X25519 alone, as before. That connection shows no `ML-KEM-768`.
- The join request sent to the host (name, addresses) and the host's answer are sealed the same way (X25519 + ML-KEM-768). If the host or the newcomer is on 0.10 or earlier, they are sealed with X25519 alone, as before.
- Choose the encryption in Settings → Network → Advanced. Hardware (the default) is AES-256 with the processor's AES instructions; software is ChaCha20. Both are equally strong. Even with hardware picked, someone whose PC (or yours) has no AES is connected with ChaCha20. Applies from the next room you enter.
- Join requests are sealed so only the host can open them: the connection server can't see what's in them or the password.
- The room password is turned into a key with 600,000 rounds of PBKDF2 and mixed into the seal. Versions 0.8 and earlier used 100,000, and can't share a password-protected room with newer ones.
- If the room's 16-digit security check code is the same on everyone's screen, no one is listening in between. Versions 0.8 and earlier show a different 12-digit code; if someone is on one of those, the line under the code says who.
- Room details and member lists from the host are accepted only within set limits, and when one person floods the chat, the excess is dropped.
- When someone leaves or is removed, the room code's key is changed. Whoever left can't take the code over or intercept people joining.
- Someone who gets the room password wrong 5 times within 10 minutes can't join that room for 10 minutes. Everyone else still can.

## VST3 plugin

Jam without adding latency to the DAW

- An audio interface's ASIO driver often allows only one program at a time. To play alongside a DAW, choose **VST link** under Connection in Settings → Audio. The DAW then uses the audio interface and the gachi plugin sends and receives the sound. Sample rate and buffer follow the DAW's settings.
- Get the plugin separately from the releases page and put it in your DAW's VST3 folder (usually `C:\Program Files\Common Files\VST3`). **Get the plugin** under Connection in Settings opens that page.
- Gather the tracks to send into a group track and put the plugin at its very end: that sound goes to the room, and the others' sound comes out mixed in right there. The end of a single track works too.
- The others' sound comes in as one mix, not a track per person. Set each person's volume and record them in the gachi app. The metronome comes in with it.
- Your own sound doesn't go to the app and back: the plugin plays it right away. Turn **Monitor** off in the room and only you stop hearing it; the room still gets it.
- It adds no latency to the DAW (sound goes out and comes back within the same block).
- Mono and stereo tracks both work. When exporting to a file, only the track's own sound passes through.
- With the plugin on several tracks, only one sends to the room; the others pass their track's sound through unchanged.
- If the DAW stalls for a moment and resumes, the old sound piled up meanwhile isn't played. Recordings fill the stall with silence so they stay in time.

## Metronome and recording

One beat for everyone, a file per person

- A metronome the whole room hears in time (BPM, time signature, 1–2 bars of count-in when turned on). Turn it on and off with the metronome button at the top; the arrow next to it holds the settings. On/off, BPM, time and count-in apply to the whole room; the click volume is yours alone. Only you hear the click: it isn't sent to the others.
- Per-track recording: each person gets a file of their own. Turn off someone's record button (●) to leave them out (you have one too).
- Pick the format from the arrow next to the record button: WAV (16-bit by default, 24-bit, 32-bit float) or FLAC (lossless compression, 16-bit or 24-bit). The format can't change while recording. Someone sending mono is saved as a mono file.
- File size: 48 kHz 16-bit WAV is about 691 MB per stereo track per hour (mono, half). FLAC depends on the sound, roughly half of that. Both are lossless, and any DAW opens WAV.
- A "mix" of everyone can be saved along with them. The mix is what you hear: everyone at your volume and mute settings, also those whose record button (●) is off. Your own sound is in it even with your monitor or your own record button off; with your mic off (muted) it's in neither the mix nor your own track. The click is left out.
- If recording can't go on (a full disk, say), the app tells you at once and stops. What was recorded until then stays.
- Recording can be turned on and off per person while it runs. Parts left out are filled with silence so the files stay in time, and someone left out from start to end gets no file.
- Recordings go into a folder like `Documents\gachi\Recordings\2026-11-16 0903 Friday jam [2N4FW8]`, with names like `Friday jam 0903 - 01 Jimin (vocals).wav` (date, time, room name, room code). In Korean or Japanese, the folder made at the first recording is `녹음` or `録音`.
- Change the folder in Settings → General. Each recording gets its own date-and-time folder inside it. If the folder you picked is gone, it's made again when you start recording.
- A very long WAV recording continues in more files per track, like `… - 2.wav` (no file passes 4 GB: every 5 hours 33 minutes at 48 kHz 16-bit).

## And more

Chat, colors, themes, languages, update notices

- Chat, a color per person (18 to choose from, on your screen only), light / dark themes.
- 한국어, English and 日本語. When a button's text doesn't fit on one line in a language, it shortens itself or shows just its icon.
- When a new version is out, the home screen says so. The app asks GitHub once at start, and never downloads or installs anything by itself. While asking, GitHub can see your internet address (IP). Turn it off with **Check for updates** in Settings → General.
- "Update now" downloads and installs it, then starts the app again (settings stay). The download runs only after gachi's signature on it is checked.
- If the others' sound is going back out through your input, the app tells you.
- Hardware acceleration (Settings → General) draws the window with the graphics card. If the screen flickers or breaks up, turn it off. Sound and encryption aren't affected; it applies after a restart.
- The diagnostic log (Settings → General) is for looking into a problem. Off, it keeps brief events and a summary of the connection every 5 minutes; on, it records the connection in detail every 2 seconds. Logs stay on this PC (up to the last 10, under 10 MB together) and are never sent anywhere. Names, chat, passwords and invite codes are never logged, and of an IP address only its kind (home network, public, …).

<br>

<div align="center">

<img src="ui/steinberg/asio-compatible-bw.svg" alt="ASIO Compatible" width="100">
&nbsp;&nbsp;
<img src="ui/steinberg/vst-compatible.svg" alt="VST Compatible" width="100">

<sub>ASIO® is a registered trademark of Steinberg Media Technologies GmbH.<br>VST® is a registered trademark of Steinberg Media Technologies GmbH.</sub>

</div>
