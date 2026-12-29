# Lets Wine set up its C: drive in a room that looks like Candor from inside.
# Part of tools/windows.sh, which gives it a view of the mounts of its own.
set -euo pipefail
room=$1 wine=$2
mount --make-rprivate /
mount --bind "$wine" "$room/run/images/wine-0"
mount -t proc proc "$room/proc"
for d in null zero urandom random; do touch "$room/dev/$d"; mount --bind "/dev/$d" "$room/dev/$d"; done
mkdir -p "$room/dev/shm"; mount -t tmpfs tmpfs "$room/dev/shm"
at=/home/you/Programs/Windows
in_there() {
	timeout 300 env -i HOME=/home/you USER=you LOGNAME=you LANG=C.UTF-8 PATH=/bin XDG_RUNTIME_DIR=/tmp WINEPREFIX=$at WINEDEBUG=fixme-all LD_LIBRARY_PATH=/run/images/wine-0/lib \
		WINEDLLOVERRIDES="mscoree,mshtml=;winemenubuilder.exe=d" $(command -v chroot) --userspec=1000:1000 "$room" "$@"
}
bin=/run/images/wine-0/bin
# there is no screen in here, and it is fine without if told so
mkdir -p "$room$at"
printf 'WINE REGISTRY Version 2\n;; All keys relative to \\\\User\\\\S-1-5-21-0-0-0-1000\n\n#arch=win64\n\n[Software\\\\Wine\\\\Drivers]\n"Graphics"="null"\n' > "$room$at/user.reg"
chown -R 1000:1000 "$room$at"
in_there $bin/wine wineboot --init
# Candor tells in its own words how a program ended, see windows-desk.c
for view in 64 32; do
	in_there $bin/wine reg add 'HKLM\Software\Microsoft\Windows NT\CurrentVersion\AeDebug' /v Debugger /d 'Z:\run\images\wine-0\bin\desk.exe %ld %ld' /f /reg:$view
done
in_there $bin/wine reg delete 'HKCU\Software\Wine\Drivers' /f
# nor does it look for Bluetooth or a Start menu each time, as Candor has both itself
in_there $bin/wine reg add 'HKLM\System\CurrentControlSet\Services\winebth' /v Start /t REG_DWORD /d 4 /f
in_there $bin/wine reg delete 'HKLM\Software\Microsoft\Windows\CurrentVersion\RunServices' /v winemenubuilder /f
# what a Windows program does not open itself goes to Candor's apps, the way web pages go there anyway
{
	printf 'REGEDIT4\r\n'
	class() { # its name, what people read, and the endings
		printf '\r\n[HKEY_LOCAL_MACHINE\\Software\\Classes\\%s]\r\n@="%s"\r\n' "$1" "$2"
		printf '\r\n[HKEY_LOCAL_MACHINE\\Software\\Classes\\%s\\shell\\open\\command]\r\n@="\\"C:\\\\windows\\\\system32\\\\winebrowser.exe\\" \\"%%1\\""\r\n' "$1"
		for ending in $3; do printf '\r\n[HKEY_LOCAL_MACHINE\\Software\\Classes\\.%s]\r\n@="%s"\r\n' "$ending" "$1"; done
	}
	class txtfile "Text" "txt log md csv json"
	class Candor.Picture "Picture" "png jpg jpeg gif webp svg"
	class Candor.Sound "Sound" "mp3 flac ogg oga wav m4a aac aif aiff opus"
	class Candor.Film "Film" "mp4 webm"
	class Candor.Packed "Packed files" "zip"
	class Folder "Folder" ""
	printf '\r\n[-HKEY_LOCAL_MACHINE\\Software\\Classes\\Folder\\shell\\open\\ddeexec]\r\n'
} > "$room/tmp/opens.reg"
in_there $bin/wine regedit /S 'Z:\tmp\opens.reg'
rm "$room/tmp/opens.reg"
in_there $bin/wineserver -k -w
# these become the ones that everybody uses, see at_home() in userland/crates/apps/src/wine.rs
rm -r "$room$at"/drive_c/users/you/{Desktop,Documents,Downloads,Music,Pictures}
sleep 1
du -sh "$room$at"
