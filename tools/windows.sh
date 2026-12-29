# What runs Windows programs: Wine, from its source. Part of build.sh.
#
# It is a file of its own, windows.img, and not in the image: whoever never opens
# a Windows program does not have to carry it. Candor fetches it when it is needed.
#
# It has two halves. The one that speaks with Linux is built with our compiler for our
# libraries, like everything in libraries.sh. The one that Windows programs see consists
# of Windows files. Clang can make these, and nothing of its own goes into them. They are
# there for programs of 32 and 64 bits, and both use the same Linux half.

WIN=$SRC/windows

windows() {
	export PATH=$LEND:$PRE/gcc/bin:$PATH
	unset PKG_CONFIG_PATH PKG_CONFIG_LIBDIR
	mkdir -p "$WIN"
	windows_tools & local a=$!
	windows_secrets & local b=$!
	wait $a; wait $b
	windows_wine
	windows_pack
}

# Its own tools, which run here while the rest is built. One makes fonts, with FreeType.
windows_tools() {
	[ -e "$WIN/tools/.ready" ] && return
	rm -rf "$WIN"/{tools,freetype}; mkdir -p "$WIN"/{tools,freetype}
	cd "$WIN/freetype"
	env -u CC -u CXX "$(src freetype)/configure" -q --prefix="$WIN/freetype/here" --disable-shared --with-{zlib,bzip2,png,brotli,harfbuzz}=no CFLAGS=-O1 > ../tools.log 2>&1
	make -s -j"$JOBS" >> ../tools.log 2>&1; make -s install >> ../tools.log 2>&1
	cd "$WIN/tools"
	env -u CC -u CXX FREETYPE_CFLAGS="-I$WIN/freetype/here/include/freetype2" FREETYPE_LIBS="$WIN/freetype/here/lib/libfreetype.a" \
		"$(src wine)/configure" -q --enable-win64 --disable-tests --without-x --without-mingw CFLAGS=-O1 >> ../tools.log 2>&1
	make -s -j"$JOBS" __tooldeps__ >> ../tools.log 2>&1
	touch .ready
}

# Encryption for programs that speak with the internet. What it needs is inside of it.
windows_secrets() {
	[ -e "$WIN/secrets/.ready" ] && return
	rm -rf "$WIN"/{secrets,nettle,libtasn1,gnutls}; mkdir -p "$WIN"/{secrets,nettle,gnutls}
	local own="--build=x86_64-pc-linux-gnu --host=$HOSTED --prefix=$WIN/secrets --libdir=$WIN/secrets/lib" to="CC=$HOSTED-gcc CXX=$HOSTED-g++"
	cd "$WIN/nettle"
	env $to CFLAGS="-O2 -g0 -fPIC" "$(src nettle)/configure" -q $own --disable-shared --enable-static --enable-fat --disable-documentation --disable-openssl > ../secrets.log 2>&1
	make -s -j"$JOBS" >> ../secrets.log 2>&1; make -s install >> ../secrets.log 2>&1
	mkdir -p "$WIN/libtasn1"; cd "$WIN/libtasn1"
	env $to CFLAGS="-O2 -g0 -fPIC" "$(src libtasn1)/configure" -q $own --disable-shared --enable-static --disable-doc >> ../secrets.log 2>&1
	make -s -j"$JOBS" >> ../secrets.log 2>&1; make -s install >> ../secrets.log 2>&1
	cd "$WIN/gnutls"
	env $to CFLAGS="-O2 -g0" PKG_CONFIG=false LIBTASN1_CFLAGS="-I$WIN/secrets/include" LIBTASN1_LIBS="-L$WIN/secrets/lib -ltasn1" NETTLE_CFLAGS="-I$WIN/secrets/include" NETTLE_LIBS="-L$WIN/secrets/lib -lnettle" HOGWEED_CFLAGS="-I$WIN/secrets/include" HOGWEED_LIBS="-L$WIN/secrets/lib -lhogweed -lnettle -lgmp" \
		"$(src gnutls)/configure" -q $own --with-included-unistring --without-p11-kit --without-idn --without-zlib --without-brotli --without-zstd --without-tpm --without-tpm2 \
		--disable-cxx --disable-doc --disable-tools --disable-tests --disable-nls --disable-libdane --disable-heartbeat-support --disable-static --enable-shared \
		--with-default-trust-store-file=/etc/ssl/certs/ca-certificates.crt --with-system-priority-file= --disable-hardware-acceleration >> ../secrets.log 2>&1
	make -s -j"$JOBS" >> ../secrets.log 2>&1; make -s install >> ../secrets.log 2>&1
	touch "$WIN/secrets/.ready"
}

# number 18 falls over some of Wine's files
windows_clang() { command -v clang-20 || command -v clang-21 || command -v clang; }

windows_wine() {
	[ -e "$WIN/wine/.ready" ] && return
	[ -e "$WIN/wine/Makefile" ] || {
		mkdir -p "$WIN/wine"; cd "$WIN/wine"
		local clang; clang=$(windows_clang)
		# without: scanners, cameras, modems, printers and the like, which Candor does not have
		CC=$HOSTED-gcc PKG_CONFIG=$HOSTED-pkg-config CFLAGS="-O2 -g0" CROSSCFLAGS="-O2 -g0" LDFLAGS="-Wl,-O1,--as-needed" i386_CC=$clang x86_64_CC=$clang \
			GNUTLS_CFLAGS="-I$WIN/secrets/include" GNUTLS_LIBS="-L$WIN/secrets/lib -lgnutls" \
			"$(src wine)/configure" --build=x86_64-pc-linux-gnu --host=$HOSTED --prefix=/ --libdir=/lib --enable-archs=i386,x86_64 --disable-tests --with-wine-tools="$WIN/tools" \
			--x-includes="$SYS/usr/include" --x-libraries="$SYS/usr/lib64" \
			--with-{x,freetype,fontconfig,gnutls,pulse,opengl,dbus,udev,xcomposite,xcursor,xfixes,xinerama,xinput2,xrandr,xrender,xshape,xshm,xxf86vm} \
			--without-{alsa,capi,cups,ffmpeg,gphoto,gssapi,gstreamer,hwloc,krb5,netapi,opencl,oss,pcap,pcsclite,sane,sdl,usb,v4l2,vulkan,wayland,gettext} > ../wine.log 2>&1
	}
	cd "$WIN/wine"; make -s -j"$JOBS" >> ../wine.log 2>&1
	touch .ready
}

# All of it in one file, with the C: drive as programs expect to find it. Making that takes
# a minute even on a fast PC, so it is done here, once, for everybody.
windows_pack() {
	local w=$WIN/whole room=$WIN/room from; from=$(src wine)
	rm -rf "$w" "$room"; cd "$WIN/wine"
	make -s install-lib DESTDIR="$w" > ../pack.log 2>&1
	# what finds the rest from wherever it lies. Its own build makes one for this PC only.
	$HOSTED-gcc -O2 -Iinclude -I"$from/include" -DBINDIR='"/bin"' -DLIBDIR='"/lib"' "$from/tools/wine/wine.c" -o "$w/bin/wine"
	cp -L "$WIN/secrets/lib/libgnutls.so.30" "$w/lib/"
	# and a program of our own, which keeps the desktop open
	"$(windows_clang)" --target=x86_64-windows -ffreestanding -fms-extensions -nostdlib -nostdinc -Os -Iinclude -I"$from/include" -I"$from/include/msvcrt" -D_UCRT \
		-fuse-ld=lld -Wl,-entry:start -Wl,-subsystem:windows "$TOP/tools/windows-desk.c" dlls/{user32/x86_64-windows/libuser32.a,advapi32/x86_64-windows/libadvapi32.a,kernel32/x86_64-windows/libkernel32.a} -o "$w/bin/desk.exe"
	find "$w" -name '*.a' -delete; rm -rf "$w/share/man" "$w/share/applications"
	find "$w/bin" "$w/lib/wine/x86_64-unix" "$w/lib/libgnutls.so.30" -type f ! -name "*.exe" -print0 | xargs -0 $HOSTED-strip --strip-unneeded
	mkdir -p "$w/licences"
	cat "$from"/{LICENSE,COPYING.LIB} > "$w/licences/wine.txt"
	cat "$(src gnutls)"/{COPYING,COPYING.LESSERv2} > "$w/licences/gnutls.txt"
	cat "$(src libtasn1)"/{COPYING,COPYING.LESSERv2} > "$w/licences/libtasn1.txt"
	cat "$(src nettle)"/{COPYING.LESSERv3,COPYINGv2,COPYINGv3} > "$w/licences/nettle.txt" # and gmp's are the same
	grep -A9 '^# Windows programs' "$TOP/sources.txt" > "$w/licences/sources.txt"

	# a room with nothing in it but what Candor has, where Wine sets it up
	mkdir -p "$room"/{bin,sbin,dev,proc,tmp,run/images/wine-0,home/you/Programs}
	cp -r "$TOP/image/root/." "$room/"
	cd "$TOP"; shared "$room" >> "$WIN/pack.log" 2>&1
	chown -R 1000:1000 "$room/home/you"; chmod 1777 "$room/tmp"
	unshare -m -p -f bash "$TOP/tools/windows-prefix.sh" "$room" "$w" >> "$WIN/pack.log" 2>&1
	rm -rf "$w/prefix"; mv "$room/home/you/Programs/Windows" "$w/prefix"
	touch -d "@$SOURCE_DATE_EPOCH" "$w/share/wine/wine.inf"
	python3 -I "$TOP/tools/windows-prefix.py" "$w" "$w/prefix" "$SOURCE_DATE_EPOCH" | tee -a "$WIN/pack.log"

	rm -f "$OUT/windows.img"
	mksquashfs "$w" "$OUT/windows.img" -comp zstd -Xcompression-level 19 -b 256K -all-root -no-xattrs -no-progress -quiet # and with the times that SOURCE_DATE_EPOCH allows
	python3 -I "$TOP/tools/release.py" windows "$OUT/windows.img" "Wine $(cat "$from/VERSION" | cut -d' ' -f3)" "$TOP/CHANGES.md" "$TOP/image/windows.json"
	ls -l "$OUT/windows.img"
}
