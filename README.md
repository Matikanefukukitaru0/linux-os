# Candor

**The computer that tells you the truth.**

Candor is a Linux distribution made from scratch: its own desktop, its own system
service, its own apps and installer, on top of the plain Linux kernel. It uses no
other distribution's packages. It looks and works like Windows where that helps,
fits on a 152 MB image (62 MB of that are the makers' files for Wi-Fi cards and Bluetooth adapters, and about 57 MB
libraries for programs you download, half of it for 3D graphics), and uses about 30 MB of
memory at the desktop.

![The Candor desktop](docs/desktop.png)

## What it is for

Most distributions differ in packages, looks and defaults. Candor is about four
everyday annoyances that people have reported for many years, and for which I
could not find a distribution that solves them out of the box.

### 1. "Why is my PC slow?"

Task managers show numbers and leave the conclusion to you. Candor draws it. The
taskbar always says in words how the PC is doing. Click it, or press Windows+W, and
it names the cause, shows the measurements behind it, and offers buttons that help.

![An app that is stuck, explained](docs/stuck.png)

- An app that hangs is not just "not responding": Candor tells whether it is going
  round in circles, waiting for something, or held up by the disk.
- An app that disappears leaves a sentence about what happened.
- The diary (Task Manager > Diary) keeps it all, in plain words, across restarts.
  That includes the power going, and what the disk check really found.
- In a terminal, `why` gives the same answer, and `why --json` every number.

### 2. "Is it safe to pull out this stick?"

On Linux a copy often looks finished while much of it is still in memory; on many
desktops the bar races to 100 % and then nothing seems to happen.

![A copy that shows its real progress](docs/copy.png)

- A stick may only have about one second's worth of data waiting, so progress is
  the real progress.
- "Done" means that the stick has confirmed it has everything.
- The taskbar says "safe to unplug" or "wait, still writing". There is no eject.
- Pull it out too early and you are told which file is incomplete.
- A small kernel patch keeps idle FAT sticks marked as clean, so other computers do
  not offer to "scan and fix" them.

### 3. "It froze, and then it closed my program"

When memory runs out, Linux first grinds to a halt and then kills something.

- Candor puts apps you are not using to sleep and packs their memory away. A click
  wakes them where they were.
- An app that eats everything is put on hold *before* the PC freezes, and you
  decide: end it, or let it carry on. Nothing in it is lost while you think.

![An app on hold](docs/hold.png)

### 4. "My window stutters because of something in the background"

The app in the window you are using gets first call on the processor and the disk. This follows
your clicks, with nothing to set up. (Settings > Speed turns it off.)

### And the internet

"Connected, no internet" is often all you are told. Candor finds out how far it gets,
from this PC to the Wi-Fi, the router and the internet, and says which part is broken
and what usually helps. A wrong password is called a wrong password.

![A network without internet, explained](docs/internet.png)

Click the network symbol in the taskbar, or press Windows+N. In a terminal, `wifi` does
the same.

### And sound

"Why do I hear nothing?" is answered like the other questions. Candor follows the sound from the program to your ear and names
the place where it stops: the program is muted, the volume is at zero, the plug sits in the wrong
socket, the monitor says that it has no speakers, there is no driver for the sound chip. Where a button can put it right, there is one.

![The sound panel](docs/sound.png)

- **What was that noise?** A list of what made a sound in the last minutes, and when. One click silences the culprit for good.
- Pull out the headphones, and the music does not blare out of the speakers. It is quiet until you say otherwise.
- A program that wants to use the **microphone** has to ask first. Until you answer, it hears silence. While something listens, the taskbar shows it.
- Each program has its own volume, and keeps it.

Click the speaker in the taskbar, use the volume keys, or turn the wheel over it. In a terminal, `sound` does the same.
**Music** plays MP3, FLAC, Ogg Vorbis, WAV, AIFF and M4A, a folder at a time and without gaps.

![Why there is no sound](docs/silent.png)

### And Bluetooth

Headphones, speakers, keyboards and mice without a cable. Click the Bluetooth symbol in the taskbar (PCs without Bluetooth
have none), or press Windows+K, and click what you want to connect. "Could not connect" is not an answer there:

- Candor says **why something does not connect**, and what to do: it is not in pairing mode, it is busy with your phone, or it
  has forgotten this PC since. How to put it into pairing mode, which most attempts fail at, is written below the list.
- The list only shows what has a name. A phone in it is told apart from headphones, with the reason why connecting it would be of no use.
- **Why do my headphones suddenly sound like a telephone?** Because a program listens through their microphone, and Bluetooth cannot do that and
  good sound at once. Candor says which program it is, and offers the other microphone. It never picks the one on the headphones by itself
  if the PC has another.
- If your headphones run empty on the bus, the speakers stay quiet until you say otherwise.
- It shows how full the batteries are, if the device tells, and warns before the mouse stops in the middle of something.
- If the only mouse is a Bluetooth mouse, it asks before you switch Bluetooth off.

![Headphones that sound like a telephone, explained](docs/bluetooth.png)

The buttons and the volume on the headphones work as well. In a terminal, `bluetooth` does the same.

### And a second screen

Plug it in and there is more room. No settings to go through first:

- **Push the mouse towards it.** Is it on the left? Push the mouse against the left edge and keep pushing: it comes out over there,
  and Candor remembers for this screen, also when it is plugged in somewhere else. No boxes to drag around until they match your desk.
- **No window gets lost.** Pull the plug, and the windows from there come to you. Plug it in again, and they go back to where they were.
- **The mouse does not get stuck** at the edge where a large screen is next to a small one.
- **It says why a screen shows less than it could.** If the cable or the socket cannot carry the full size, or only 30 pictures
  a second, the panel says so, instead of leaving you with a blurry picture and a guess.
- A new size that turns out to be unreadable goes back by itself after 15 seconds.

![Two screens](docs/screens.png)

Windows+P goes through the usual ways: more room, the same picture on both, only this one, only the other one.
Windows+Shift+Left or Right sends a window over. A laptop with a screen plugged in can be closed and goes on over there.

### And new versions

Candor gets them by itself, while you work, and never restarts on its own. A new version is written next to the one that runs, and
takes over the next time you switch on, which takes no longer than any other start.

- Only the parts that differ are fetched. Between two builds of this system, that was 18 to 29 MB of 141 MB.
- **If a new version does not start on your PC, the old one is back by itself** after two tries at most, and Candor says so. That it
  "starts" means that the desktop came and stayed.
- You can go back to the version before with two clicks (Settings > Updates). Your files stay as they are.
- **Did it get slower?** Candor measures how long this PC takes to start and how much memory is in use, and shows both next to the version
  before. If something got worse, it says so without being asked.
- If the internet comes from a phone, it asks before it fetches anything.
- Each version is signed. What is not signed by the right key is not touched, wherever it came from.

![A new version, ready for the next start](docs/updates.png)

In a terminal, `update` does the same. So far there is no place on the internet with new versions; whoever publishes Candor
sets that up once, see [Build it](#build-it).

### And a browser

Candor comes without one, which keeps it small. **Get Firefox**, in the Start menu and on the taskbar,
fetches it with one click straight from Mozilla, in the language of your keyboard, checks that it is exactly
what Mozilla published, and gives it its place in the Start menu, on the taskbar and for links. From
then on Firefox keeps itself up to date. If the connection breaks in the middle, it goes on where it was.
Removing it is one click too, and you are asked whether your bookmarks go with it.

![Firefox on Candor](docs/firefox.png)

If a hotel's or café's Wi-Fi wants you to sign in, a button opens the page for it.

### And programs you download

Double-click a packed file (`.zip`, `.tar.xz` and the like) and Files unpacks it, into one folder, even if
whoever packed it did not think of that. Double-click a program and it runs. The first time, Candor asks, and says what kind of
program it is and what it could do. When it is over, you are told how it ended. Most Linux
programs count on shared libraries, parts that they do not bring along. The usual ones are
there, up to GTK 3, and AppImages open directly. Firefox, Visual Studio Code, Inkscape and GIMP
run just as their makers offer them.

Older programs, and most games, only know X11, the way Linux showed windows until a few years ago. They run too,
in windows like all others. Each gets an X server of its own the moment it asks for one, about 10 MB of memory,
and that ends with the program. So a PC that runs none of them pays nothing for it, and copy and paste works
between all of them.

![The Arduino editor, a Java program that only knows X11](docs/x11.png)

![Visual Studio Code on Candor](docs/vscode.png)

So do programs that draw with 3D graphics, such as Blender, Krita and Telegram. If the PC has no graphics chip
that Candor knows, the processor draws instead, and Candor tells you so rather than letting you wonder why it is slow.

![Blender on Candor](docs/blender.png)

If a file cannot run on this PC, you do not get "exec format error" or an empty window, but the
reason, down to the part that is missing, and which version of it to look for instead.

![A program that cannot run, explained](docs/program.png)

In a terminal, `what FILE` says the same.

### And programs for Windows

Open an `.exe` or `.msi` file, and it runs. What makes that possible is [Wine](https://www.winehq.org), and usually that means to
install it, to wonder about "prefixes", and to read a wall of text if something fails. Here it takes one click, the first time you open
such a file. A PC that never sees one carries nothing for it.

![7-Zip and PuTTY for Windows on Candor](docs/windows.png)

- Installers work as they do on Windows. What they install is in the Start menu, with its own picture, and "Windows programs"
  there lists all of it and removes it again.
- **You are told what is the matter.** "It needs a part that is not there: UnityPlayer.dll", or "It tried to use memory that does not belong to
  it", rather than a page of addresses. What cannot run here at all, such as drivers and programs for DOS, says so before it starts.
- Programs for Windows 3.1 run too, which 64-bit Windows itself gave up long ago.
- Games that use DirectX up to 11 draw with the graphics chip, where Candor has a driver for it.
- They see your files. Their C: drive is a folder, *Home > Programs > Windows*, and Documents, Pictures and Downloads are your own.
- Candor keeps them no further away from your files than any other app, and there are far more harmful programs for Windows than for Linux.
  So it asks before the first run, and it is right to be picky.

Tried so far: 7-Zip, PuTTY and a program made with .NET. Many more are known to work with Wine, which has
[a list of its own](https://appdb.winehq.org), and some never will: what checks your PC for cheats, or brings a driver of its own.

Try the four at the top safely with **Troublemaker**, an app in the Start menu that
misbehaves on purpose.

## Try it

You need an x86-64 PC with 256 MB of memory or more, or a virtual machine.

```bash
qemu-system-x86_64 -m 1024 -smp 2 -cdrom out/candor.iso
```

For a real PC, write the ISO to a stick with any image writer, or on Linux with `dd`,
and start from it. Secure Boot has to be off. Nothing on the PC is touched until you
choose *Install Candor*, which takes over a whole disk, and says clearly what is on
that disk first. Until then your files are kept in memory only, and gone when you
switch off.

Good to know: Windows key opens Start and you can type at once, Windows+arrow
snaps, Windows+E opens Files, Windows+N shows networks, the volume keys work, Windows+W asks why, Alt+Tab switches, Print takes
a screenshot.

## Build it

On Debian or Ubuntu, with [Rust](https://rustup.rs) installed:

```bash
sudo apt install build-essential flex bison bc gawk python3 libelf-dev libssl-dev curl patch xz-utils bzip2 zstd cpio rsync xorriso erofs-utils mtools perl pkg-config kmod m4 ninja-build cmake python3-packaging python3-mako python3-yaml shared-mime-info
```

```bash
sudo apt install clang llvm-18-dev libclang-18-dev libclang-cpp18-dev libclc-18-dev libllvmspirvlib-18-dev llvm-spirv-18 spirv-tools glslang-tools
```

The second line is for tools that build the 3D drivers. The 18 in it is the version of LLVM in
Ubuntu 24.04; elsewhere, put the number that your system's `clang` has.

```bash
rustup target add x86_64-unknown-linux-musl
```

Wine is a file of its own, `out/windows.img`, and only `./build.sh windows` builds it. That takes these as well:

```bash
sudo apt install clang-20 lld-20 llvm-20 squashfs-tools
```

```bash
./build.sh
```

This downloads the sources listed in `sources.txt` (about 1.2 GB, half of it firmware), checks them against their
checksums, and ends with `out/candor.iso`. The first time takes a while, because it builds a compiler
and about 90 libraries as well. Single steps work too, for example
`./build.sh userland image iso`.

### New versions

Installed PCs fetch new versions from the address in `image/updates.json`, and believe those that are signed with a key they know.
That key is made once, on a PC that is yours alone. Windows, Linux and macOS have the program for it:

```bash
ssh-keygen -t ed25519 -C candor -f candor-release
```

`candor-release` is the secret half. Give it a password, keep a copy somewhere safe, and never put it into this repository: whoever has it can
change every PC with Candor, and without it these PCs take no new version from you again. `candor-release.pub` is the other half, and no secret.
New images trust it after this:

```bash
CANDOR_KEY=candor-release.pub ./build.sh key
```

For each version, write what is new at the top of `CHANGES.md`, and then:

```bash
./build.sh userland image iso release
```

That puts a small file into `out/release`, `candor.txt`. It says what is new, and holds the checksums of all the rest. Take it to the PC with the key, and sign it
(this needs OpenSSH 8.1 or later):

```bash
ssh-keygen -Y sign -f candor-release -n candor-update candor.txt
```

Put the `candor.txt.sig` that this makes next to it. The last step checks it:

```bash
./build.sh seal
```

Most of what is in Candor comes with a licence that asks to hand out its source code along with it. This puts all of it next to the rest, in parts that unpack into the same folder:

```bash
./build.sh sources
```

`out/release` then holds everything that belongs on the internet. On GitHub, that is a release with the tag `v` and the number, for example `v0.3`.
The repository has to be public, because PCs fetch from it without an account.

Wine only comes with a version if `out/windows.img` has changed. `./build.sh windows` writes its checksum and its address into `image/windows.json`, so do that
before the image. `release` then puts `windows.img` next to the rest, and it belongs on the internet too.

## What it cannot do

This is a first version, and it would be odd for it to hide its limits.

- **Sound** comes from the sockets and speakers of the PC, from monitors, from USB and from Bluetooth. The built-in speakers and
  microphones of many laptops made since about 2019 need extra files from their makers, and stay silent; Candor says so. Sound goes to one
  place at a time, in stereo. The Music app does not play Opus and Windows Media files, and there is no video player yet. Browsers play films.
- **3D graphics** (OpenGL) come from the graphics chip only on PCs with Intel graphics from about 2007
  on, except for the first Atom netbooks. Everywhere else, AMD and Nvidia included, the processor draws them:
  right, but slowly. Enough for Krita or Telegram, not for most games. There is no Vulkan, which newer games need.
- **Programs from elsewhere.** It runs Linux programs for 64-bit PCs, AppImages, scripts for
  the shell and Bash, and 32-bit programs that bring everything with them. Programs that only know X11 can do
  without two things here: icons next to the clock, and dragging something from one program into another.
  Packages (.deb, .rpm) and Python do not run either.
- **Programs for Windows.** What Wine cannot do, Candor cannot: DirectX 12, drivers, most guards against cheating, and programs from the Microsoft
  Store. Films inside of games often stay black.
  Files cannot unpack `.7z`, `.rar` and files with a password yet. Emoji show up as little boxes.
- **Wi-Fi** is there for most cards from Intel, Qualcomm Atheros, Realtek, MediaTek and
  Ralink and some from Broadcom and Marvell, but has only been tested with simulated radios so far. Not
  supported: many Broadcom cards in older laptops and Macs, company and university logins
  (802.1X), and WEP. Signing in on a network's web page needs Firefox, so get it at home first.
- **Bluetooth** has only been tested with an imitated adapter and imitated devices so far. Music travels as SBC, which every pair of headphones
  understands, and not in the finer ways that some know besides (AAC, aptX, LDAC, LE Audio). Phones, printers, game controllers and
  sending files are not supported.
- **AMD and Nvidia graphics** use the plain picture the firmware sets up, at one
  resolution and without sleep. Intel graphics have a real driver.
- **Several screens** need Intel graphics, for the same reason. They have only been tested with pretended ones so far. All of them show
  things equally large, so on a very sharp one next to an ordinary one, choose a smaller size for it.
- **One user**, no login password. Do not use it for secrets on a PC
  that others can reach.
- The disk is not encrypted.
- **New versions** replace everything except the small boot loader, which stays as it was installed. If a version starts, but something else in
  it is wrong, only you can notice, and go back.
- It has been tested in virtual machines (BIOS and UEFI), **not yet on real PCs**. The Intel 3D drivers have
  only been started against a pretended chip, which draws nothing.
  Expect surprises there, above all with sleep and graphics.

[docs/how-it-works.md](docs/how-it-works.md) explains the insides, the measurements
and the sources for the problems above.

## Licence

GPL-3.0-or-later, except the kernel patch (GPL-2.0, as the kernel). Fonts and
icons have their own free licences, in `userland/assets`. The files that Wi-Fi cards and Bluetooth adapters
need (firmware) are their makers' and mostly not free software: they may be passed on, but come
without source code. Their licences are in the image, in `/usr/share/licences/firmware`.
