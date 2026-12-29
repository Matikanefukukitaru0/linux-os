# How Candor works

## The problems, and who reported them

Each of the four ideas started from complaints that are easy to find and old:

| Problem | Where people describe it |
|---|---|
| A copy to a USB stick looks finished long before it is | [KDE bug 281270](https://bugs.kde.org/show_bug.cgi?id=281270), [Ubuntu bug 30640](https://launchpad.net/bugs/30640), ["Do not unplug yet! Files are still being transferred..."](https://discuss.kde.org/t/do-not-unplug-yet-files-are-still-being-transferred/5782) |
| Writing to a slow stick stalls the whole PC | [LWN: The pernicious USB-stick stall problem](https://lwn.net/Articles/938015/) |
| Apps are closed without a word when memory is short | [Fedora: "Systemd-oomd very aggressive in killing apps"](https://bugzilla.redhat.com/show_bug.cgi?id=1941170), [Ubuntu: "Systemd-oomd frequently kills applications on 8GB RAM machine"](https://launchpad.net/bugs/1969248) |
| Or the PC locks up instead | [Fedora: "systemd-oomd doesn't kick in on high memory pressure, leading to system lockup"](https://bugzilla.redhat.com/show_bug.cgi?id=2248071) |

Parts of the answers exist. [psi-notify](https://www.mankier.com/1/psi-notify) warns
about pressure, [Mission Center](https://itsfoss.com/mission-center/) shows it nicely,
and Android has long frozen apps in the background. I did not find a
desktop distribution that puts them together and explains the result to someone who
does not know what a page cache is. That does not prove there is none.

## The parts

```
GRUB ─▶ Linux + start.img ─▶ system.img (read-only) ─▶ init ─┬─▶ steward   (root)
                                                             └─▶ desktop   (you)
                                                                   ▲ │ Wayland
                                         steward starts apps ─▶ Files, Notepad, …
```

Everything written for Candor is one program, `/bin/candor`, that goes by many names.
One file means one copy in memory. An empty Notepad adds about 3 MB.

| Part | What it does | Where |
|---|---|---|
| init | finds the system, mounts it, sets up memory, starts and restarts the other two, says goodbye properly | `userland/crates/init` |
| steward | starts apps, measures, explains, decides who naps, looks after sticks, installs, keeps Candor up to date | `userland/crates/steward` |
| update | fetches and installs a new version, in two processes | `userland/crates/update` |
| desktop | Wayland compositor, taskbar, Start menu, windows; draws with the processor only | `userland/crates/shell` |
| toolkit | drawing, text, buttons, for the desktop and the apps | `userland/crates/ui` |
| apps | Files, Notepad, Pictures, Paint, Calculator, Terminal, Task Manager, Settings, Minesweeper, Get Firefox, Install, Troublemaker, and the one that runs programs from elsewhere | `userland/crates/apps` |
| core | what they share: the reasoning behind "Why?", the protocol, keyboards, copying and unpacking files | `userland/crates/core` |

From others, built from source by `build.sh`: Linux 6.18 LTS, BusyBox, musl,
e2fsprogs, GRUB, for Wi-Fi wpa_supplicant with OpenSSL and libnl, and for Bluetooth BlueZ. For programs from
elsewhere, glibc and [about 50 shared libraries](#the-shared-libraries). The firmware for
Wi-Fi cards and Bluetooth adapters comes ready-made from linux-firmware, as their makers publish it.

The system is a single compressed, read-only file. It cannot be half updated or slowly
fall apart, and a power cut cannot damage it. Your files live on a partition of their own.

## "Why?"

Once a second the steward reads what the kernel measures anyway, per app: processor
time, memory, disk traffic, and *pressure*, the share of time in which something had to
wait. `core/src/why.rs` turns that into findings. It is a plain function from numbers
to sentences, without any access to the system, so every rule has a test.

The rules for the rules:

- Nothing is claimed without a measurement, and the measurement is shown.
- Being busy is not a problem in itself. Something must be kept waiting before Candor
  says that the PC is being slowed down.
- If no single app is to blame, it says so.
- One busy second is not news: a finding has to be there twice, and to be gone three
  times, before the taskbar changes.

Whether a silent app loops or waits is judged by its processor use and by what the kernel
says its main process is doing.

## Sticks

1. `strict_limit` and `max_bytes` on the stick's writeback settings allow about a
   second's worth of waiting data, following the speed the kernel measures. Whoever
   writes is held to the stick's real speed, so any program's progress is honest, and
   a slow stick no longer fills memory.
2. `fanotify` tells the steward about each change at once, and which file it was.
3. When writing pauses for a quarter of a second, everything is flushed.
4. "Safe" is shown when a full sync that began *after* the last change has succeeded
   and the kernel lists nothing as unwritten since. Changes to files are heard of at once.
   A new folder, a new name or a deletion made in a terminal may take half a second to show.
5. The patch in `patches/` makes FAT set its "dirty" mark on the first change rather than
   on mounting, and clear it after a sync, as exFAT does already.

Files copies to a temporary name and gives the file its real name at the end, so an
interrupted copy never looks like a complete one.

## Memory

- Memory is compressed (zram with zstd) before anything else happens.
- Every app has a control group. Below 15 % free memory, the app that has not been
  looked at for longest is frozen and its memory is pushed into the compressed area.
  Focusing it thaws it.
- Below 7 %, whoever is growing fastest is stopped. If napping apps are still being
  packed away, it only has to wait a moment for that. Otherwise it is put on hold and
  the user is asked.
- The desktop and the steward have reserved memory, so they always respond.

## Focus

The app in front has a processor weight of 800, and so does one that is just starting.
Other visible ones have 200, and the rest 30.
The same goes for the disk (BFQ). Weights only matter when there is competition, so
nothing is wasted.

## Wi-Fi and the internet

Everything else is built into the kernel, but Wi-Fi drivers are modules, so that a PC only spends
memory on its own card. `tools/pick-firmware.py` picks the firmware that these drivers ask for.

Speaking to a radio means reading what strangers send. The program that does so,
wpa_supplicant, runs as a user of its own. Beyond an ordinary user's rights it can change network
settings and send raw network packets, no more. The steward tells it what to do. If a card cannot work, the steward says why, with the card's number.

After joining, and when you open the panel, the steward checks how far this PC gets:

1. It asks the network's own name server for a made-up name ending in `.example`, which
   is reserved and cannot exist. "No such name" means that the internet answers.
   An address means that the network wants you to sign in first.
2. No answer? Then it asks two of the internet's root name servers. If they answer, only the
   network's name server is broken.
3. No answer either? Then it checks whether the router is there at all.

There is no "connectivity check" page at some company that gets opened each time. The
question goes to the name server that hears every name you look up anyway.

What to know about it:

- Saved passwords are in `/data/wifi.json`. Only root can read it, but the disk is not
  encrypted: whoever takes out the disk can read them. They are never in a log.
- The channels and power are those allowed everywhere, unless the router names its
  country. Some channels that your country allows may therefore not be used.
- It has been tested with the kernel's simulated radios, which behave like a real network
  from the driver upwards: WPA2, WPA3, open and hidden networks, wrong and changed passwords, no address, no
  internet, a silent router, sign-in pages. For 44 common cards the test checks that their driver is
  found and loads. Whether each card then works, only the card can tell.

## Sound

Programs on Linux usually speak to a sound server called PulseAudio, or to one that pretends to be it. Candor has a server of its
own (`userland/crates/sound`) that speaks the same language, so programs need not know the difference. Those that speak
to the sound chip directly, through ALSA, are led to it as well.

Why not take one of the existing ones? Because the questions that Candor answers have to be answered where the sound passes through. Which
program made that noise, whether it is silent itself or was silenced, whether anything is plugged in: the server knows it, tells the steward, and
everything else (the panel, `sound`, the Music app) only shows it. It is also small: it is part of Candor's one program, and uses
less than 3 MB of memory of its own while it plays.

- It runs as a user of its own, and only that user may open the sound devices. So no program can listen to the microphone past
  the server, and the server cannot read your files. Which program is asking, it finds out from the kernel and not from the program.
- It asks for its place on the processor ahead of everything else (`SCHED_RR`), and keeps between 24 and 150 ms of sound in hand, as much as the
  programs allow. If it was late once, it keeps more from then on.
- When nothing has played for five seconds, it closes the device and sleeps.
- If the steward has to be started anew, the sound goes on, and the new steward finds the server again.
- An app that plays or listens is not put to sleep when memory runs low. If the others asleep do not make enough room, the app that wants more is
  put on hold instead, and says so.
- Playing 44,100 Hz music alone, the chip is set to 44,100 Hz, and nothing is converted. Otherwise the server converts, with a
  filter whose errors are at least 72 dB below the loudest sound.
- The microphone's "no" is not an error. A program that is told "no" often gives up for good or crashes, so it hears silence instead, and can hear you
  as soon as you allow it.
- If a device refuses to work, sound goes to the next best one, and the panel says why.

The Music app reads files with [Symphonia](https://github.com/pdeljanov/Symphonia). It hands over four seconds at a time and
sleeps in between. For programs from elsewhere there is FFmpeg with only the parts for H.264, HEVC and AAC, which is what browsers leave to the system.

What was tried, and what was not: Intel's HD Audio and a USB device as QEMU pretends them, and the kernel's loopback device for
the microphone. The tests record what the chip is told to play and check its pitch, its strength and that there
are no gaps. How real chips, sockets and speakers behave, only a real PC can tell.

Not there: the firmware for the digital signal processors in newer laptops, JACK and PipeWire programs, more than two speakers,
an output for each program, and recording what the PC plays. The play, pause and skip keys of a keyboard reach the Music app, but not a
browser or other programs.

## Bluetooth

The part that speaks with the devices is `bluetoothd` from BlueZ, as everywhere on Linux. It expects two companions that Candor does not have:

- **A message bus.** BlueZ can only be spoken to over D-Bus. Instead of the usual server for that, the steward itself
  sits at the other end of the wire (`core/src/dbus.rs`), and takes no wishes from programs from elsewhere. So those cannot pair or remove a device.
- **A sound server that knows Bluetooth.** Candor's own learned it: packing music as SBC (`core/src/sbc.rs`), and the two ways in which
  voices travel. The steward does the talking with headsets about calls (`steward/src/headset.rs`), and hands the open line to the sound server.

How it behaves:

- The service only runs if the PC has an adapter that is switched on, and something is paired or the panel is open. Otherwise Bluetooth costs no memory at all.
- `bluetoothd` listens to strangers, so it runs as a user of its own, with rights over the network but not over your files. New devices only get in
  while the panel is open.
- BlueZ reports things like `br-connection-page-timeout`. `Trouble` in `core/src/bluetooth.rs` turns that into a reason and a remedy.
- Music is sent ahead by about 150 ms. If packets do not get away in time for a while, a finding says that the connection is weak.
- Calls use mSBC (16,000 Hz) if the headset can do it, and else what telephones have used since the seventies (8,000 Hz).
- If the service falls over, it is started again, and the devices come back.

What was tried, and what was not: the tests plug an imitated USB adapter into the virtual PC (`tests/bluetooth/dongle.py`), so that Linux uses the driver
of a real one. Behind it is the emulator that comes with BlueZ, and in the same air are imitated headphones, headsets, keyboards, mice and phones.
[Bumble](https://github.com/google/bumble) plays those, which shares no code with what runs on the PC. What the headphones receive is
unpacked by a decoder of its own (`tests/bluetooth/sbc.py`) and checked for its pitch and for gaps. Pairing with a code that is typed on a keyboard is imitated by the adapter, because
the emulator does not know it. How real adapters, distance and other radios nearby behave, only a real PC can tell.

## Several screens

Everything is drawn into one picture that is as large as all screens together, and each of them shows its part (`shell/src/out.rs`).
That is the cheapest way without a graphics chip: a second screen costs its own dots in memory, and only what changes on it is drawn. What
belongs where is decided in `shell/src/screens.rs`:

- The kernel says when something was plugged in, on any of the graphics cards. The desktop waits 0.4 seconds for the plug to settle, reads what
  the screen says about itself (EDID), and lights it. A screen is recognised by maker, model and serial number, not by its socket.
- The main one has the taskbar, the symbols on the desktop and all panels. A new screen never takes that away, and never mirrors by itself:
  what is on yours may not be meant for everybody in the room.
- Nobody can know on which side a screen stands. It starts on the right, and as long as nobody has said otherwise, 260 dots of pushing against
  another edge move it there. Corners do not count, as people throw the mouse there all the time.
- When a screen goes, each window remembers where it was. If the only screen goes, which is what some do when they are switched off at
  their button, nothing changes at all.
- What a screen asks for is compared with what the graphics card offers for it. If the first is missing in the second, something between them cannot
  carry it, and the panel says that. If the card refuses a size, or has too few feeders for one more screen, the next smaller one
  is tried, and otherwise the reason is shown.
- Programs learn of all screens in the usual ways, `wl_output` for Wayland and RandR for X11.

What was chosen is in `~/.config/candor/screens.json`.

## New versions

The disk has two places for the system, `a` and `b`. One runs, the other is free for the next version.

1. **Looking.** About once a day, a process fetches the description of the newest version: its number, what is new, size and SHA-256 of each file.
   It is signed with Ed25519, the way `ssh-keygen -Y sign` does it, so the secret key can stay on a PC that does not build Candor. The public
   key is in the image. This process has a user of its own that owns one folder and nothing else.
2. **Comparing.** A release also has a list with a short checksum of each block of 4096 bytes. The process makes the same for the version on the
   disk, which takes about as long as reading 150 MB, and fetches only the blocks that are missing, as ranges of the files. If it is
   interrupted, even by the power going, it finds what it has already in the same way.
3. **Writing.** Another process, with rights but without a word to the internet, checks the signature again, puts old and new blocks together
   in the free place, compares the SHA-256 of each whole file, writes it all to the disk and reads it back from there. Only then does it
   leave a note for the boot loader. Both run after everything else on the PC, with little memory.
4. **Trying.** GRUB counts the tries in that note before it starts the new version. If the kernel panics, if the system is not found, if the desktop falls
   over five times or has not come and stayed within three minutes, the PC restarts by itself, and after two tries it is the old version
   again. If GRUB cannot write the count, it does not try at all.
5. **Settling.** After the desktop has been there for 12 seconds, or when you switch off before that, the steward makes the new version the
   normal one. The old one stays until the next version needs its place.

The note is a file of 1024 bytes in GRUB's own format. All that changes in it lies within one sector, which a disk writes whole or not at all.
A disk that is slow does not hold anybody up: the steward leaves the writing to a thread.

The comparison in Settings uses the middle value of the last 15 starts, and says nothing before there are three of each version. A
difference of less than a tenth counts as none.

A version that did not start, or that somebody went back from, is not fetched by itself again. The one after it is.

## Programs from elsewhere

- What a file is, is read from its contents and not from its name (`core/src/program.rs`): which
  system and processor it was made for, whether it needs shared libraries and which, which
  interpreter a script asks for. Files, the desktop, Start, `open` and `what` all ask there.
- For a program that uses shared libraries, Candor looks for each of them where the system's
  loader would (the folders that the program names, then the system's own), and for what
  those need in turn, and compares the versions asked for with those that are there. So
  "Missing: libvulkan.so.1" is a finding, not a guess, and it is there before you start anything.
- An AppImage is a small program with a filesystem behind it. The steward mounts that
  filesystem, read-only and without any special rights for what is in it, for as long as the program
  runs (`steward/src/images.rs`). Nothing is unpacked, and only what is used is read.
- A "yes" is remembered on the file itself, together with its size and the time it was last
  changed. If either changes, you are asked again. Sticks have no room for such a note, so
  you are asked every time.
- A small app, `program`, runs the file in a terminal of its own and waits for its end. A
  program that opens windows is shown without that terminal, and if it crashes, "Why?" and
  the diary tell about it, as with Candor's own apps.
- Some programs replace themselves, as Firefox does after an update, and some only start the real one. Linux
  ends everything in a terminal together with the program it was opened for. So `program` holds on to the terminal
  for as long as anything started in it has a window or is busy.
- Its window goes by its own title, but always with the sign for programs from elsewhere,
  even if it claims to be, say, Settings.
- If a program ends because it found a library or a display missing, its last words are
  translated, instead of only shown.
- A window that does not answer for 3 seconds is said to be stuck. Big programs from elsewhere
  often do not listen while they load, so in its first minute such a window has 20 seconds, and
  every new picture in it counts as an answer.
- Such a program has the same rights as any app here (see [Security](#security-plainly)). The question before
  the first run is the only hurdle.

### Firefox

"Get Firefox" (`apps/src/browser.rs`) asks Mozilla's server which version is the newest, fetches the list of checksums
(SHA-512) and then Firefox itself. All of it comes over https, checked against the usual list of
authorities, without a proxy, and with nothing in the request that tells you or Candor apart.

- It is unpacked while it arrives, into a hidden folder. That saves the room for the packed file. Only if
  the checksum fits does it get its name and a place in the Start menu. If not, or if you press Stop, nothing is left.
- If the connection breaks, it asks for the rest only.
- If the PC's clock is wrong, no certificate is valid. Candor then sets the clock over the internet and tries again.
- It lies in `Programs/Firefox` in your own files, so Firefox can update itself, as it does on
  other systems (tried with the step from 162.0.1 to 162.0.2). Candor changes nothing in it.
- Its place in the Start menu is a `.desktop` file, the usual way on Linux. Programs from elsewhere that
  write one appear there too, with their own picture (`core/src/installed.rs`).

Links and web pages open in it from anywhere: Files, the desktop, `open ADDRESS`, and other programs, which
ask for `xdg-open` or go through GLib. The other way round, what you open from Firefox's list of downloads
goes to Candor's apps.

A second copy of Firefox hands its page to the first one over D-Bus, a message service between
programs. Candor's own apps do not use it. So the steward starts it with the first program from elsewhere, for
that user only, and stops it 20 seconds after the last one (`steward/src/bus.rs`).

### Programs for Windows

These run with Wine, which is built from its source like everything else (`tools/windows.sh`), for programs of 64 and 32 bits. The
latter need no 32-bit libraries from Linux. It is not in the image, but in a file of its own, `windows.img`.

- **Getting it.** The image knows the file's address, size and checksum (`image/windows.json`), and as the image is signed, that vouches for
  the file too. The app "Windows programs" (`apps/src/windows.rs`) fetches it into *Programs/Windows* in your files, adds up the checksum on the way, and
  throws it away if that is wrong. It needs no rights that you do not have.
- **Nothing is unpacked.** The steward mounts the file like an AppImage, so 110 MB on the disk do for 700 MB of files.
- **The C: drive** takes Wine half a minute to make on a slow PC. So it is made while Candor is built, and only copied. Wine fills it with 390 MB of copies of
  its own files, which programs hardly look at. `tools/windows-prefix.py` turns them into placeholders with nothing but their descriptions and pictures,
  which Wine knows how to deal with: 62 MB.
- **One host for all.** An app without a window, `wine` (`apps/src/wine.rs`), runs for as long as any Windows program does and 40 seconds longer. It holds
  what they share: Wine's server, the X server and Wine's desktop. Each program still is an app of its own for the steward, with its own place in the taskbar, its
  own share of the PC and its own name in "Why?". Which window belongs to whom, the desktop learns from the process that made it.
- With them runs one small Windows program of our own, `tools/windows-desk.c`. It keeps the desktop open, and tells which programs are installed the moment that changes.
- **Before it starts**, Candor reads the program's file (`core/src/program.rs`): for which Windows and processor it was made, whether it is a driver or a mere part of
  a program, whether it asks for DirectX 12, which is not there, or for .NET. For the latter, Candor offers to fetch what Wine's makers have for that.
- **After it ended**, the last words of Wine are translated. A number at the end means nothing with Windows programs that have windows, so Candor does not make
  anything of it.
- **The Start menu** shows the shortcuts that installers make, except those that lead to texts, web pages or uninstallers. Pictures are read
  from the programs themselves (`core/src/windows.rs`), with a careful eye on sizes, as such files come from anywhere.
- **What they open** themselves, texts, pictures, sounds, folders and web pages, goes to Candor's own apps, unless a Windows program has claimed that kind
  of file. Wine's `winebrowser` hands it to `open`, like programs for Linux do (`tools/windows-prefix.sh`).
- Waiting for each other, which games do thousands of times a second, is the kernel's work (NTSYNC) and costs little.

### The shared libraries

Which ones, was decided by counting: `tools/library-survey.py` went through the downloads of 19
popular programs (browsers, editors, chat, games, graphics) and listed what they expect
from the system and do not bring along. What several of them want is there: glibc and the C++ runtime,
GLib, GTK 3 with what it draws and writes with, the X11 and Wayland client libraries,
fonts, NSS, CUPS, libusb, ALSA, PulseAudio and udev as libraries, the parts of FFmpeg that browsers need for films, D-Bus, and a few small ones. With them come some
things that programs look for: certificates (Mozilla's list), time zones, text encodings,
the fonts, a list of file types, a keyboard, and Bash for their start scripts.

`tools/libraries.sh` builds all of it from the makers' sources, with a compiler that `build.sh`
builds first, so nothing is taken from the system that you build on. Candor's own apps use none of it. The
libraries take room on the disk, but no memory until a program asks for them.

Not there on purpose, for now: Vulkan, and libraries for 32-bit Linux programs.

What that comes to, tried with the makers' own downloads in the emulator:

| Program | Result |
|---|---|
| Firefox | works, with sound, the microphone, and films in H.264 with AAC |
| Visual Studio Code, Inkscape | work |
| Google Chrome for Testing | works, also with a web page; the usual Chrome only comes as .deb or .rpm |
| Deno | works |
| GIMP | works; its first start is long, because it asks each of its plug-ins once |
| Krita, Telegram, Sublime Text, Blender | work, with 3D graphics; Blender was only tried with a graphics chip |
| Zed | works; it warns when the processor draws |
| Kdenlive | works: takes in a film and plays it, with sound; its first start is long |
| KeePassXC (Qt 5), Arduino IDE 1.8 (Java 8), GIMP 2.10 (GTK 2) | work; all three only know X11 |
| A small game made with Godot 3.6 | works, with looking around by mouse and full screen; it only knows X11 as well |

### Programs that only know X11

X11 programs draw to a server, and somebody has to manage their windows. The server is Xwayland, which shows what it
gets on a Wayland desktop. The manager is a part of Candor's desktop (`shell/src/xwm.rs`, `x11.rs`), so
these windows get the same titles, the same taskbar and the same rules as all others.

Usually all X11 programs share one server, that runs all the time or stays once it was needed. Here, **every program has
its own**:

- The steward gives each program from elsewhere a number, `DISPLAY=:7` for example, and nothing else. Whoever runs the program
  (`apps/src/x11.rs`) listens at that address. Only at the first knock it starts the server, which then takes over the waiting guest.
  Programs that speak Wayland never knock.
- The server runs in the same group as its program. So its memory and its work count as the program's, in the
  Task Manager and in every explanation; it is paused and slowed down along with it, and it goes when the program goes.
  It takes about 9 MB, or more once there are large windows.
- The server connects to the desktop twice, once to show pictures and once to be managed, over a second
  socket that is only for this. The windows of both sides are matched by a number that the server puts on each (`xwayland-shell`).
- Programs on different servers cannot see each other's windows or keys, as they could on a shared one. That is order, not a
  locked door: all programs run as the same user.
- Copy and paste is carried from one server to the other and to Wayland programs by the desktop (`xclip.rs`), and what was
  copied stays when the program ends.

A few things that only X11 programs do: menus are bare windows that hold on to the mouse, so when you click on
something of the desktop's, it closes them for the program. Old games make a window as large as the screen instead of asking for
full screen, and get that. Games that turn the view with the mouse are told how far it really moved,
without the acceleration of the pointer.

With a graphics chip that Candor knows, the server draws with it as well (glamor), and programs get at it directly. Otherwise
everything goes through shared memory. OpenGL is there in both cases (GLX 1.4, up to OpenGL 4.6).

### 3D graphics

Programs draw with OpenGL through Mesa, the usual collection of drivers. Candor has two kinds of them:

- **The graphics chip draws**: Intel's since about 2007 except in the first Atom netbooks (`crocus` up to the 4th
  generation of Core, `iris` after that),
  and in a virtual PC the chip that the real one lends (`virgl`).
- **The processor draws**: everywhere else (`llvmpipe`). That is slower and warms the PC, but the picture is the same, and
  it is about 12 times as fast as Mesa's simple way of doing it. It costs a compiler in the image, LLVM, cut down to
  what is needed for this.

The desktop itself still puts the screen together with the processor, as before, and needs none of this. It asks
the graphics chip for pictures laid out in plain rows, looks at them in the memory where they are, and takes over
only what has changed (`shell/src/dma.rs`). While the chip is still busy with a picture, that window waits and no other.

Candor says which of the two it is, and why: in Settings under About, and when a program keeps the PC busy
because its drawing falls to the processor (`core/src/graphics.rs`). The second is measured, by the time
that the threads for drawing have used.

What was tried, and what was not: the programs above ran in QEMU, with a lent chip (`virgl`) and without
one (`llvmpipe`). The Intel drivers were started against `drm-shim`, a pretended chip that comes with Mesa: they
take on every generation from the 965GM of 2007 to Raptor Lake. That shows that they are built right and find
their chip, not that the picture is right on a real one.

QEMU 8.2 without hardware help gets one AVX2 instruction wrong (`vpgatherdd` with `ymm4` as the index), and Mesa uses it.
In such a PC, set `-cpu IvyBridge`, as the tests do. Otherwise Krita stays empty and Telegram crashes.

## What was measured

In QEMU without hardware help (a slow, emulated PC), by `tests/run.py`:

| What | Result |
|---|---|
| Image | 152 MB, of which 45 MB firmware and 6 MB drivers for Wi-Fi, 17 MB firmware for Bluetooth, and about 57 MB shared libraries and what belongs to them, half of it for 3D graphics. Sound made it 5 MB larger, with its drivers and film formats |
| Playing an MP3 | 2.7 MB of memory for the sound server, 1.7 MB for the Music app, 25 wake-ups a second for both; no gap in the sound while three programs take all the processor they can get and the steward is killed |
| Drawing 3D pictures with the processor, 1366 × 768, two see-through layers (on a server's processor, not in the emulator) | about 150 a second |
| Memory in use at the desktop, on a PC with 256 MB | 26 to 32 MB |
| From switching on to the desktop, installed on a disk | 9 to 10 s (BIOS), 13 to 15 s (UEFI) |
| Processor use when idle | 1 to 3 % of one emulated core |
| Slowest answer while an app eats all memory (768 MB PC) | 0.01 to 0.13 s |
| Three apps of 330 MB each and Notepad on a 1 GB PC | all stay alive, none held |
| Share of the processor for the app in front of two equal rivals | 67 %, or 33 % with the setting off |
| Installing to an empty disk | under 10 s |
| Shutting down | 0.2 to 0.3 s |

These numbers come from an emulator. Real PCs will differ.

One thing is unexplained. In well over a hundred virtual starts, one ended in a kernel
panic two seconds in, while the kernel was changing its own code (`sched_clock_cpu`). The
same picture is [known from QEMU's emulation](https://launchpad.net/bugs/2051965), and the
kernel used here has the fix for a [similar kernel bug](https://lkml.indiana.edu/hypermail/linux/kernel/2506.2/02328.html),
so the emulator is the likely cause. That is not proven. `tests/run.py` prints the start
of the trace if it happens again.

Sleep works in QEMU with four kinds of USB controller (USB 1, USB 2, USB 3 without message
interrupts, none). With its USB 3 controllers in their usual mode the PC does not wake up:
the controller never answers the kernel's first command. The emulation is the likely cause
here too, but only a real PC can tell.

## Testing

```bash
cd userland && cargo test --workspace
```

```bash
CANDOR_CMDLINE="console=ttyS0 candor.serial" ./build.sh userland image iso
```

```bash
./build.sh testtools
```

```bash
tests/run.py
```

The first runs the unit tests. The second builds an image with a root shell on
the serial port, which `tests/run.py` needs, and the third the access point for its Wi-Fi
tests and the air between its Bluetooth devices. `tests/run.py` starts virtual PCs and uses them with a mouse and a keyboard, pulls
sticks out in the middle of a copy and the plugs of screens out of their sockets, switches routers off, cuts the power,
installs versions that do not start, and checks the filesystems afterwards. Run `./build.sh image iso` again before giving the image to
anyone, so that the root shell is gone.

## Security, plainly

- Apps run as one ordinary user without a way to become root. The steward does the few things
  that need it, over a socket only that user can open.
- Any app or program you run can do what you can do: read your files and ask the steward to open or close
  apps. It could also mark another program as allowed. Only the Install app can ask for a disk to be erased.
- Sticks are mounted so that programs on them cannot gain rights. Other systems'
  partitions are opened read-only.
- Names in a packed file that lead out of the folder are left out, and you are told. Nothing in it can
  overwrite a file that was there before.
- The filesystem inside an AppImage is read by the kernel itself. A file made to exploit a mistake
  there could gain more rights than a program should have, as a manipulated stick could anywhere.
- New versions of Candor must be signed. The signature is checked by the process that fetches them and once more by the one that installs them.
  An old version, even a signed one, is never taken for a new one. The files on the boot partition are not checked at each start, so somebody with a
  screwdriver can change them, as on most PCs without Secure Boot.
- What listens to the radio runs as a user of its own, with rights over the network but not over your files.
- There is no login password, no disk encryption, no firewall. Nothing listens on the network.
