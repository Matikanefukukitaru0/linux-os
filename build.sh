#!/bin/bash
# Builds Candor from source. No distribution's packages go into the result:
# the host only lends its compilers and the tools that write disk images.
#
#   ./build.sh            everything, ending with out/candor.iso
#   ./build.sh userland image iso       only these steps
#
# Steps: fetch kernel musl busybox e2fsprogs grub userland image iso
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")"
TOP=$PWD OUT=$PWD/out
SRC=$OUT/src DL=$OUT/downloads PRE=$OUT/tools
JOBS=${JOBS:-$(nproc)}
# extra words for the kernel command line, for tests
CMDLINE=${CANDOR_CMDLINE:-}
export SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-1766600000}
mkdir -p "$SRC" "$DL" "$PRE" "$OUT/logs"

fetch() {
	local name sum urls url
	while read -r name sum urls; do
		case "$name" in ''|'#'*) continue ;; esac
		[ -e "$SRC/$name/.ready" ] && continue
		local ok=
		for url in $urls; do
			local f=$DL/${url##*/}
			[ -e "$f" ] || curl -fsSL --retry 3 --connect-timeout 20 -o "$f.part" "$url" && mv -f "$f.part" "$f" 2>/dev/null || true
			if [ -e "$f" ] && echo "$sum  $f" | sha256sum -c --status; then ok=1; break; fi
			rm -f "$f"
		done
		[ "$ok" ] || { echo "Could not get $name, or it is not the file it should be." >&2; return 1; }
		rm -rf "${SRC:?}/$name"
		tar xf "$f" -C "$SRC"
		if [ -d "$TOP/patches/$name" ]; then
			for p in "$TOP/patches/$name"/*.patch; do patch -s -p1 -d "$SRC/$name" < "$p"; done
		fi
		touch "$SRC/$name/.ready"
	done < sources.txt
}

kernel() {
	cd "$SRC"/linux-*/
	make -s x86_64_defconfig
	./scripts/kconfig/merge_config.sh -m .config "$TOP/kernel/candor.config" > /dev/null
	make -s olddefconfig
	make -s -j"$JOBS" bzImage KBUILD_BUILD_USER=candor KBUILD_BUILD_HOST=candor KBUILD_BUILD_TIMESTAMP="@$SOURCE_DATE_EPOCH"
	cp arch/x86/boot/bzImage "$OUT/linux"
}

musl() {
	cd "$SRC"/musl-*/
	./configure --prefix="$PRE/musl" --disable-shared > /dev/null
	make -s -j"$JOBS"
	make -s install
	make -s -C "$SRC"/linux-*/ headers_install INSTALL_HDR_PATH="$PRE/musl"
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
	cargo build --release --target x86_64-unknown-linux-musl -p candor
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
	ln -sf ../bin/candor "$r/sbin/init"
	install -m755 "$OUT/mke2fs" "$OUT/e2fsck" "$r/sbin/"
	install -m755 image/dhcp.sh "$r/usr/lib/candor/dhcp.sh"
	ln -sf /run/resolv.conf "$r/etc/resolv.conf"
	ln -sf /proc/mounts "$r/etc/mtab"
	ln -s ../bin "$r/usr/bin"; ln -s ../sbin "$r/usr/sbin"
	licences "$r/usr/share/licences"

	# The boot loader, ready for the installer to put on a disk.
	local g=$PRE/grub b=$r/usr/lib/candor/boot
	local mods="part_gpt part_msdos fat iso9660 normal configfile linux all_video search search_label test echo halt reboot keystatus"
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
	sed "s|@FROM@|candor.installed|; s|@CMDLINE@|quiet loglevel=3 $CMDLINE|" image/grub.cfg > "$b/grub.cfg"

	# The memory disk that finds the rest.
	mkdir -p "$OUT/start"/{bin,dev,proc,sys,medium,newroot}
	install -m755 "$OUT/candor" "$OUT/start/init"
	touch "$OUT/start/stage1"
	(cd "$OUT/start" && find . -mindepth 1 | sort | cpio -o -H newc --quiet --reproducible -R 0:0 | zstd -19 -q) > "$m/candor/start.img"
	cp "$OUT/linux" "$m/candor/linux"
	# lz4 because it unpacks fastest on a slow processor
	mkfs.erofs -zlz4hc,12 -C65536 -T"$SOURCE_DATE_EPOCH" --all-root -Efragments,dedupe --quiet "$m/candor/system.img" "$r"
	(cd "$m/candor" && sha256sum linux start.img system.img > sums)
}

# Everything in the image is free software; its licences travel with it.
licences() {
	mkdir -p "$1"
	cp "$SRC"/linux-*/COPYING "$1/linux.txt"
	cp "$SRC"/linux-*/LICENSES/preferred/GPL-2.0 "$1/GPL-2.0.txt"
	cp "$SRC"/busybox-*/LICENSE "$1/busybox.txt"
	cp "$SRC"/musl-*/COPYRIGHT "$1/musl.txt"
	cp "$SRC"/e2fsprogs-*.*/NOTICE "$1/e2fsprogs.txt"
	cp "$SRC"/grub-2*/COPYING "$1/grub.txt"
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
	sed "s|candor.installed ||" "$OUT/root/usr/lib/candor/boot/grub.cfg" > "$m/candor/grub.cfg"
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
	pids=(); for s in kernel busybox e2fsprogs grub userland; do step $s & pids+=($!); done
	for p in "${pids[@]}"; do wait "$p"; done
	step image; step iso
else
	for s in "$@"; do step "$s"; done
fi
[ ! -e "$OUT/candor.iso" ] || ls -lh "$OUT/candor.iso"
