#!/bin/bash
# Builds Candor from source. No distribution's packages go into the result:
# the host only lends its compilers and the tools that write disk images.
#
#   ./build.sh            everything, ending with out/candor.iso
#   ./build.sh userland image iso       only these steps
#
# Steps: fetch kernel musl busybox e2fsprogs grub wifi glibc gcc libraries userland image iso
#        windows (what runs Windows programs, a file of its own: out/windows.img)
#        testtools (what tests/run.py needs for the Wi-Fi tests, not in the image)
#        key (once: new images believe what this key signs; CANDOR_KEY=file.pub ./build.sh key)
#        release (puts what image and iso made into out/release, with candor.txt to sign)
#        sources (puts the source code of all that is in there next to it, as the licences ask)
#        seal (puts the signature candor.txt.sig to it, and checks it)
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")"
TOP=$PWD OUT=$PWD/out
SRC=$OUT/src DL=$OUT/downloads PRE=$OUT/tools
SYS=$PRE/system HOSTED=x86_64-candor-linux-gnu
JOBS=${JOBS:-$(nproc)}
# extra words for the kernel command line, for tests
CMDLINE=${CANDOR_CMDLINE:-}
export SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-1766600000}
mkdir -p "$SRC" "$DL" "$PRE" "$OUT/logs"
. tools/libraries.sh
. tools/windows.sh

# Sees to it that one of the archives is there, and calls it $f.
get() {
	local name=$1 sum=$2 url; shift 2
	for url in "$@"; do
		f=$DL/${url##*/}
		[ -e "$f" ] || curl -fsSL --retry 3 --connect-timeout 20 -o "$f.part" "$url" && mv -f "$f.part" "$f" 2>/dev/null || true
		if [ -e "$f" ] && echo "$sum  $f" | sha256sum -c --status; then return; fi
		rm -f "$f"
	done
	echo "Could not get $name, or it is not the file it should be." >&2; return 1
}

fetch() {
	local name sum urls f
	while read -r name sum urls; do
		case "$name" in ''|'#'*) continue ;; esac
		[ -e "$SRC/$name/.ready" ] && continue
		get "$name" "$sum" $urls
		rm -rf "${SRC:?}/$name"
		tar xf "$f" -C "$SRC"
		if [ -d "$TOP/patches/$name" ]; then
			for p in "$TOP/patches/$name"/*.patch; do patch -s -p1 -d "$SRC/$name" < "$p"; done
		fi
		touch "$SRC/$name/.ready"
	done < sources.txt
}

kernel() {
	cd "$SRC"/linux-6*/
	make -s x86_64_defconfig
	make -s mod2yesconfig # what is not named in our own list is built in
	./scripts/kconfig/merge_config.sh -m .config "$TOP/kernel/candor.config" > /dev/null
	make -s olddefconfig
	export KBUILD_BUILD_USER=candor KBUILD_BUILD_HOST=candor KBUILD_BUILD_TIMESTAMP="@$SOURCE_DATE_EPOCH"
	make -s -j"$JOBS" bzImage modules
	cp arch/x86/boot/bzImage "$OUT/linux"
	rm -rf "$OUT/modules"
	make -s modules_install INSTALL_MOD_PATH="$OUT/modules" INSTALL_MOD_STRIP=1
}

musl() {
	cd "$SRC"/musl-*/
	./configure --prefix="$PRE/musl" --disable-shared > /dev/null
	make -s -j"$JOBS"
	make -s install
	make -s -C "$SRC"/linux-6*/ headers_install INSTALL_HDR_PATH="$PRE/musl"
}

# ---- shared libraries, for programs from elsewhere ----
# Candor itself does not use them. What is built here goes to $SYS, which looks
# like the root of a system; image() takes from it what programs need to run.

glibc() {
	rm -rf "$SYS" "$SRC/glibc-build" "$LIBS"
	# the compiler finds lib64 only by way of lib, so that has to exist too
	mkdir -p "$SYS"/lib "$SYS/usr/lib" "$SRC/glibc-build" && cd "$SRC/glibc-build"
	make -s -C "$SRC"/linux-6*/ headers_install INSTALL_HDR_PATH="$SYS/usr"
	"$(echo "$SRC"/glibc-2*/configure)" -q --prefix=/usr --libdir=/usr/lib64 libc_cv_slibdir=/usr/lib64 libc_cv_rtlddir=/lib64 \
		--with-headers="$SYS/usr/include" --enable-kernel=6.1 --enable-stack-protector=strong --enable-bind-now \
		--disable-werror --disable-nscd --disable-build-nscd --disable-profile --without-selinux \
		CFLAGS="-O2 -g0" MAKEINFO=: > /dev/null
	make -s -j"$JOBS"
	make -s install DESTDIR="$SYS"
}

# The host's compiler could build the rest, but the libraries that come with a
# compiler (for C++ above all) are needed from source too.
gcc() {
	local d
	for d in gmp mpfr mpc; do ln -sfn "$(echo "$SRC"/$d-[0-9]*)" "$(echo "$SRC"/gcc-1*)/$d"; done
	rm -rf "$SRC/gcc-build" "$PRE/gcc"
	mkdir -p "$SRC/gcc-build" "$PRE/gcc/bin" && cd "$SRC/gcc-build"
	for d in ar as ld nm objcopy objdump ranlib readelf strip; do ln -s "$(command -v $d)" "$PRE/gcc/bin/$HOSTED-$d"; done
	PATH=$PRE/gcc/bin:$PATH "$(echo "$SRC"/gcc-1*/configure)" -q --target=$HOSTED --prefix="$PRE/gcc" --with-sysroot="$SYS" \
		--enable-languages=c,c++ --disable-bootstrap --disable-multilib --disable-nls --disable-libsanitizer --disable-libssp \
		--disable-libquadmath --disable-libvtv --disable-libitm --disable-gcov --disable-lto --enable-default-pie \
		--enable-default-ssp --with-system-zlib=no CFLAGS="-O1 -g0" CXXFLAGS="-O1 -g0" \
		CFLAGS_FOR_TARGET="-O2 -g0" CXXFLAGS_FOR_TARGET="-O2 -g0" MAKEINFO=: > /dev/null
	PATH=$PRE/gcc/bin:$PATH make -s -j"$JOBS"
	PATH=$PRE/gcc/bin:$PATH make -s install
	cp -P "$PRE/gcc/$HOSTED"/lib64/{libgcc_s,libstdc++,libatomic,libgomp}.so* "$SYS/usr/lib64/"
	rm -f "$SYS"/usr/lib64/*.py
}

busybox() {
	cd "$SRC"/busybox-*/
	make -s defconfig > /dev/null
	# later lines win when a config is re-read, so ours go last
	while read -r l; do
		local k=${l#\# }; k=${k%%[= ]*}
		case "$k" in CONFIG_*) sed -i "/^$k=/d;/^# $k is/d" .config; echo "$l" >> .config ;; esac
	done < "$TOP/image/busybox.config"
	yes '' 2>/dev/null | make -s oldconfig > /dev/null || true
	make -s -j"$JOBS" CC="$PRE/musl/bin/musl-gcc" SKIP_STRIP=n busybox busybox.links
	cp busybox busybox.links "$OUT/"
}

e2fsprogs() {
	mkdir -p "$SRC/e2fsprogs-build" && cd "$SRC/e2fsprogs-build"
	CC="$PRE/musl/bin/musl-gcc" CFLAGS=-Os LDFLAGS=-static "$SRC"/e2fsprogs-*.*/configure -q --disable-nls --disable-defrag \
		--disable-debugfs --disable-imager --disable-resizer --disable-uuidd --disable-fuse2fs --without-libarchive > /dev/null
	make -s -j"$JOBS" libs
	make -s -j"$JOBS" -C misc mke2fs
	make -s -j"$JOBS" -C e2fsck e2fsck
	strip -o "$OUT/mke2fs" misc/mke2fs
	strip -o "$OUT/e2fsck" e2fsck/e2fsck
}

# What speaks to the other end of a Wi-Fi connection, and the cryptography it needs.
wifi() {
	local w=$PRE/wifi cc=$PRE/musl/bin/musl-gcc
	export PKG_CONFIG_LIBDIR=$w/lib/pkgconfig PKG_CONFIG_PATH=
	(
		mkdir -p "$SRC/openssl-build" && cd "$SRC/openssl-build"
		CC=$cc "$(echo "$SRC"/openssl-3*/Configure)" linux-x86_64 --prefix="$w" --libdir=lib -Os -ffunction-sections -fdata-sections \
			no-shared no-tests no-apps no-docs no-async no-dso no-engine no-legacy no-module no-comp no-ssl3 no-tls no-dtls no-quic \
			no-ui-console no-srp no-srtp no-ct no-cms no-ts no-ocsp no-sm2 no-sm3 no-sm4 no-idea no-seed no-camellia no-aria no-bf no-cast \
			no-rc2 no-rmd160 no-whirlpool no-siphash no-ml-dsa no-ml-kem no-slh-dsa no-argon2 > /dev/null
		make -s -j"$JOBS" build_libs
		make -s install_dev
	)
	(
		mkdir -p "$SRC/libnl-build" && cd "$SRC/libnl-build"
		CC=$cc LDFLAGS=-static CFLAGS="-Os -ffunction-sections -fdata-sections" "$(echo "$SRC"/libnl-3*/configure)" -q --prefix="$w" \
			--disable-shared --enable-static --disable-cli --disable-debug > /dev/null
		make -s -j"$JOBS" && make -s install
	)
	cd "$SRC"/wpa_supplicant-*/wpa_supplicant
	cp "$TOP/image/wpa_supplicant.config" .config
	hostap wpa_supplicant wpa_supplicant
}

hostap() { # what to make, and where it goes
	make -s -j"$JOBS" CC="$PRE/musl/bin/musl-gcc" PKG_CONFIG="pkg-config --static" LDFLAGS="-static -Wl,--gc-sections -L$PRE/wifi/lib" \
		EXTRA_CFLAGS="-I$PRE/wifi/include -Os -ffunction-sections -fdata-sections" "$1"
	strip -o "$OUT/$2" "$1"
}

testtools() {
	export PKG_CONFIG_LIBDIR=$PRE/wifi/lib/pkgconfig PKG_CONFIG_PATH=
	(
		cd "$SRC"/hostapd-*/hostapd
		cp "$TOP/tests/hostapd.config" .config
		hostap hostapd hostapd
	)
	cd "$SRC"/iw-*/
	make -s CC="$PRE/musl/bin/musl-gcc" PKG_CONFIG="pkg-config --static" LDFLAGS=-static
	strip -o "$OUT/iw" iw
	# Bluetooth chips that exist only in memory, and what is behind them
	local b x f=(); b=$(echo "$SRC"/bluez-*); x=$OUT/air.d; rm -rf "$x"; mkdir -p "$x"
	ln -s "$b"/lib/bluetooth "$x/bluetooth"
	for x in emulator/{server,btdev} src/shared/{mainloop,mainloop-notify,timeout-mainloop,io-mainloop,util,queue} lib/bluetooth/{hci,bluetooth}; do f+=("$b/$x.c"); done
	"$PRE/musl/bin/musl-gcc" -static -O1 -w -D_GNU_SOURCE -DHAVE_SYS_RANDOM_H -I"$b" -I"$b/lib" -I"$OUT/air.d" -I"$PRE/wifi/include" -s -o "$OUT/air" "$TOP/tests/bluetooth/air.c" "${f[@]}" \
		-L"$PRE/wifi/lib" -L"$PRE/wifi/lib64" -lcrypto
	rm -r "$OUT/air.d"
}

grub() {
	# this list is missing from the 2.12 release
	echo 'depends bli part_gpt' > "$(echo "$SRC"/grub-2*/grub-core)/extra_deps.lst"
	local p
	for p in i386-pc x86_64-efi; do
		(
			mkdir -p "$SRC/grub-build-$p" && cd "$SRC/grub-build-$p"
			"$(echo "$SRC"/grub-2*/)configure" -q --prefix="$PRE/grub" --target="${p%-*}" --with-platform="${p#*-}" --disable-nls \
				--disable-werror --disable-grub-mkfont --disable-grub-mount --disable-device-mapper --disable-libzfs > /dev/null
			make -s -j"$JOBS"
			make -s install
		)
	done
}

userland() {
	cd "$TOP/userland"
	# the ciphers for fetching things from the internet are in C
	CC_x86_64_unknown_linux_musl="$PRE/musl/bin/musl-gcc" cargo build --release --target x86_64-unknown-linux-musl -p candor
	cp target/x86_64-unknown-linux-musl/release/candor "$OUT/candor"
	python3 "$TOP/tools/crate-licences.py" > "$OUT/crates.txt"
}

image() {
	local r=$OUT/root m=$OUT/medium
	rm -rf "$r" "$m" "$OUT/start"
	mkdir -p "$r"/{bin,sbin,etc,dev,proc,sys,run,tmp,data,home,media,usr/share/candor,usr/lib/candor/boot} "$m/candor"
	cp -r image/root/. "$r/"
	install -m755 "$OUT/busybox" "$r/bin/busybox"
	while read -r l; do ln -sf busybox "$r/bin/${l##*/}"; done < "$OUT/busybox.links"
	install -m755 "$OUT/candor" "$r/bin/candor"
	local a
	for a in $("$OUT/candor" --list); do ln -sf candor "$r/bin/$a"; done
	ln -sf ../bin/candor "$r/sbin/init"; ln -sf ../bin/candor "$r/sbin/ldconfig"
	"$OUT/candor" --pointers "$r/usr/share/icons/default"
	install -m755 "$OUT/mke2fs" "$OUT/e2fsck" "$r/sbin/"
	install -m755 image/dhcp.sh "$r/usr/lib/candor/dhcp.sh"
	install -m755 "$OUT/wpa_supplicant" "$r/sbin/"
	ln -s ../bin/busybox "$r/sbin/modprobe" # where the kernel looks for it
	# they only change along with the kernel, and packing them takes a while
	local have; have=$(cat "$OUT/linux" tools/pick-firmware.py sources.txt | sha256sum)
	if [ "$(cat "$OUT/drivers.for" 2> /dev/null)" != "$have" ]; then
		rm -rf "$OUT/drivers" "$OUT/drivers.for"; drivers "$OUT/drivers"; echo "$have" > "$OUT/drivers.for"
	fi
	cp -r "$OUT/drivers/." "$r/"
	shared "$r"
	ln -sf /run/resolv.conf "$r/etc/resolv.conf"
	ln -sf /proc/mounts "$r/etc/mtab"
	ln -sf /run/machine-id "$r/etc/machine-id"
	ln -s ../bin "$r/usr/bin"; ln -s ../sbin "$r/usr/sbin"
	licences "$r/usr/share/licences"
	shared_licences "$r/usr/share/licences"

	# The boot loader, ready for the installer to put on a disk.
	local g=$PRE/grub b=$r/usr/lib/candor/boot
	local mods="part_gpt part_msdos fat iso9660 normal configfile linux all_video search search_label test echo halt reboot keystatus loadenv"
	cat > "$OUT/early.cfg" <<-'X'
		search --no-floppy --label CANDOR-BOOT --set root
		set prefix=($root)/candor/grub
		configfile ($root)/candor/grub.cfg
	X
	loader() { # format, early config, output, more modules
		"$g/bin/grub-mkimage" -O "$1" -d "$g/lib/grub/${1%-eltorito}" -c "$2" -p /candor/grub -o "$3" $4 $mods
	}
	loader i386-pc "$OUT/early.cfg" "$b/core.img" biosdisk
	loader x86_64-efi "$OUT/early.cfg" "$b/bootx64.efi" "efi_gop efi_uga"
	cp "$g/lib/grub/i386-pc/boot.img" "$b/boot.img"
	# The same for the disc or stick, which has another name.
	sed 's/CANDOR-BOOT/CANDOR/' "$OUT/early.cfg" > "$OUT/early-iso.cfg"
	loader i386-pc-eltorito "$OUT/early-iso.cfg" "$m/candor/bios.img" biosdisk
	loader x86_64-efi "$OUT/early-iso.cfg" "$OUT/bootx64-iso.efi" "efi_gop efi_uga"
	cp image/grub.cfg "$b/grub.cfg"
	sed "s|@CMDLINE@|quiet loglevel=3 $CMDLINE|" image/menu.cfg > "$b/menu.cfg"
	python3 -I tools/release.py version CHANGES.md > "$r/usr/share/candor/version.json"
	cp image/updates.json image/windows.json "$r/usr/share/candor/"
	local v; v=$(python3 -I -c 'import json, sys; print(json.load(sys.stdin)["name"])' < "$r/usr/share/candor/version.json")
	printf 'NAME="Candor"\nID=candor\nPRETTY_NAME="Candor %s"\nVERSION_ID=%s\n' "$v" "$v" > "$r/etc/os-release"

	# The memory disk that finds the rest.
	mkdir -p "$OUT/start"/{bin,dev,proc,sys,medium,newroot}
	install -m755 "$OUT/candor" "$OUT/start/init"
	touch "$OUT/start/stage1"
	(cd "$OUT/start" && find . -mindepth 1 | sort | cpio -o -H newc --quiet --reproducible -R 0:0 | zstd -19 -q) > "$m/candor/start.img"
	cp "$OUT/linux" "$m/candor/linux"
	# lz4 because it unpacks fastest on a slow processor
	mkfs.erofs -zlz4hc,12 -C65536 -T"$SOURCE_DATE_EPOCH" --all-root -Efragments,dedupe --quiet "$m/candor/system.img" "$r"
	cp "$b/menu.cfg" "$OUT/menu.cfg"
}

# Drivers for Wi-Fi, Bluetooth and sound, and the programs that they load into cards.
drivers() {
	mkdir -p "$1/lib/firmware"
	cp -r "$OUT/modules/lib/modules" "$1/lib/"
	find "$1/lib/modules" \( -name "*hwsim*" -o -name "*aloop*" -o -name build -o -name source \) -delete
	find "$1/lib/modules" -name "*.ko" -print0 | xargs -0 -P"$JOBS" -n8 xz --check=crc32 --lzma2=dict=1MiB
	local v; v=$(basename "$1"/lib/modules/*)
	depmod -b "$1" "$v"
	(cd "$1/lib/modules/$v" && rm -f modules.*.bin modules.builtin* modules.order modules.softdep modules.symbols modules.weakdep modules.devname)
	python3 -I tools/pick-firmware.py "$OUT/modules" "$SRC"/linux-firmware-* "$OUT/firmware" "$1/usr/share/licences/firmware"
	cp -r "$OUT/firmware/." "$1/lib/firmware/"
	for v in regulatory.db regulatory.db.p7s; do
		xz --check=crc32 --lzma2=dict=1MiB -c "$SRC"/wireless-regdb-*/$v > "$1/lib/firmware/$v.xz"
	done
}

# Everything that runs on the PC is free software. The programs for Wi-Fi and
# Bluetooth cards run on the cards; their makers allow handing them out, but keep the source.
# All licences travel with the image.
licences() {
	mkdir -p "$1"
	cp "$SRC"/linux-6*/COPYING "$1/linux.txt"
	cp "$SRC"/linux-6*/LICENSES/preferred/GPL-2.0 "$1/GPL-2.0.txt"
	cp "$SRC"/busybox-*/LICENSE "$1/busybox.txt"
	cp "$SRC"/musl-*/COPYRIGHT "$1/musl.txt"
	cp "$SRC"/e2fsprogs-*.*/NOTICE "$1/e2fsprogs.txt"
	cp "$SRC"/grub-2*/COPYING "$1/grub.txt"
	cp "$SRC"/openssl-3*/LICENSE.txt "$1/openssl.txt"
	cp "$SRC"/libnl-3*/COPYING "$1/libnl.txt"
	cp "$SRC"/wpa_supplicant-*/COPYING "$1/wpa_supplicant.txt"
	cp "$SRC"/wireless-regdb-*/LICENSE "$1/wireless-regdb.txt"
	cp userland/assets/fonts/OFL-atkinson.txt "$1/font-atkinson.txt"
	cp userland/assets/fonts/OFL-noto.txt "$1/font-noto.txt"
	cp userland/assets/icons/LICENSE "$1/icons-lucide.txt"
	cp "$OUT/crates.txt" "$1/rust-libraries.txt"
	cp LICENSE "$1/candor.txt"
	cp sources.txt "$1/sources.txt"
}

# One file that starts from a disc or a stick, on old PCs (BIOS) and new ones (UEFI).
iso() {
	local m=$OUT/medium efi=$OUT/efi.img iso=$OUT/${1:-candor.iso}
	# a stick has one place and no choice
	sed 's|/candor/$place/|/candor/|; s|candor.installed=$place $trial ||; /^if .*other/,/^fi/d' "$OUT/root/usr/lib/candor/boot/menu.cfg" > "$m/candor/grub.cfg"
	rm -f "$efi" "$iso"
	truncate -s 2880K "$efi"
	mformat -i "$efi" -f 2880 -N 0ca4d042 ::
	mmd -i "$efi" ::EFI ::EFI/BOOT
	mcopy -i "$efi" "$OUT/bootx64-iso.efi" ::EFI/BOOT/BOOTX64.EFI
	xorriso -as mkisofs -quiet -V CANDOR -R -J -o "$iso" \
		--grub2-mbr "$PRE/grub/lib/grub/i386-pc/boot_hybrid.img" -partition_offset 16 \
		-b candor/bios.img -c candor/boot.cat -no-emul-boot -boot-load-size 4 -boot-info-table --grub2-boot-info \
		-eltorito-alt-boot -append_partition 2 0xef "$efi" -e --interval:appended_partition_2:all:: -no-emul-boot \
		"$m"
}

# The public half of the key for signing. The secret half is never needed here:
# whoever has it can put a new version on every PC with Candor.
key() {
	[ -n "${CANDOR_KEY:-}" ] || { echo "Say where the public key is: CANDOR_KEY=candor-release.pub ./build.sh key" >&2; return 1; }
	python3 -I tools/release.py trust "$CANDOR_KEY" image/updates.json
}

# Everything that belongs to a version. Once candor.txt is signed, “seal” makes it ready for the internet.
release() {
	local r=$OUT/release from=$OUT/root/usr/share/candor
	if grep -q candor.serial "$OUT/menu.cfg"; then echo "This image was made for tests. Build it again without CANDOR_CMDLINE." >&2; return 1; fi
	cmp "$from/updates.json" image/updates.json || { echo "Run “./build.sh image iso” first: updates.json has changed since." >&2; return 1; }
	grep -q '"[0-9a-f]\{64\}"' image/updates.json || { echo "The image trusts no key yet, so no PC would take this version. See “New versions” in README.md." >&2; return 1; }
	rm -rf "$r"; mkdir -p "$r"
	cp "$OUT/linux" "$OUT/medium/candor/start.img" "$OUT/medium/candor/system.img" "$OUT/menu.cfg" "$OUT/candor.iso" "$r/"
	# Wine is not part of a version, but PCs look for it beside the first one that knows it
	if grep -q "/v$(python3 -Ic 'import json, sys; print(json.load(open(sys.argv[1]))["name"])' "$from/version.json")/" image/windows.json; then
		python3 -I tools/release.py check "$OUT/windows.img" "$from/windows.json"
		cp "$OUT/windows.img" "$r/"
	fi
	python3 -I tools/release.py make "$r" "$from/version.json" "$r"/{linux,start.img,system.img,menu.cfg}
}

# This repository, and the makers' archives where build.sh looks for them. Only the firmware is
# missing, which has no source, apart from the one kind whose source is put in here. It comes in
# parts that every way of sending can carry, and that all unpack into the same folder.
sources() {
	local version name sum urls f at list=$OUT/sources; version=$(python3 -Ic 'import json, sys; print(json.loads(sys.argv[1])["name"])' "$(python3 -I tools/release.py version CHANGES.md)")
	git diff --quiet HEAD || { echo "Commit your changes first, so that the source is that of the version." >&2; return 1; }
	at=candor-$version-source
	rm -rf "$list"; mkdir -p "$list/$at/out/downloads" "$OUT/release"
	git archive HEAD | tar x -C "$list/$at"
	while read -r name sum urls; do
		case "$name" in
			''|'#'*) ;;
			linux-firmware-*) mkdir "$list/$at/firmware"; get "$name" "$sum" $urls; tar xf "$f" -C "$list/$at/firmware" --strip-components=1 "$name"/{carl9170fw,WHENCE} ;;
			*) get "$name" "$sum" $urls; ln "$f" "$list/$at/out/downloads/" ;;
		esac
	done < sources.txt
	rm -f "$OUT/release/$at"*.tar
	local part=1 room=$((450 * 1000 * 1000)) all=0 size
	( cd "$list"; export LC_ALL=C; find "$at" ! -type d ! -path "$at/out/*" -printf '%s %p\n' | sort -k2; find "$at/out" -type f -printf '%s %p\n' | sort -k2 ) > "$list/all"
	while read -r size f; do
		all=$((all + size))
		if [ $all -gt $room ]; then part=$((part + 1)) all=$size; fi
		echo "$f" >> "$list/$part"
	done < "$list/all"
	for f in $(seq $part); do
		tar cf "$OUT/release/$at-$f.tar" -C "$list" --files-from="$list/$f" --owner=0 --group=0 --numeric-owner --mtime="@$SOURCE_DATE_EPOCH"
	done
	rm -rf "$list"; ls -l "$OUT/release/$at"*
}

seal() {
	python3 -I tools/release.py seal "$OUT/release" image/updates.json
	# it is in candor.update now
	rm "$OUT/release/candor.txt" "$OUT/release/candor.txt.sig"
}

step() {
	local t=$SECONDS
	# not "if ( step )": bash then ignores failures inside the step
	( "$1" ) > "$OUT/logs/$1.log" 2>&1 &
	if wait $!; then echo "$1: done in $((SECONDS - t)) s"; else
		echo "$1: failed. The end of out/logs/$1.log:"; tail -25 "$OUT/logs/$1.log"; return 1
	fi
}

if [ $# = 0 ]; then
	step fetch
	step musl
	# these do not depend on each other
	pids=(); for s in kernel busybox e2fsprogs grub wifi userland; do step $s & pids+=($!); done
	for p in "${pids[@]}"; do wait "$p"; done
	# and what programs from elsewhere need, one after the other
	step glibc; step gcc; step libraries
	step image; step iso
else
	for s in "$@"; do step "$s"; done
fi
[ ! -e "$OUT/candor.iso" ] || ls -lh "$OUT/candor.iso"
