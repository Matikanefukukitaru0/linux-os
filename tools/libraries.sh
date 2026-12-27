# The shared libraries that programs from elsewhere count on. Part of build.sh.
#
# Which ones: tools/library-survey.py asked 19 popular programs (docs/how-it-works.md).
# All are built with our own compiler for our own glibc, into $SYS. Programs that
# are needed along the way run there too, through small scripts in $LEND.

LEND=$PRE/lend LIBS=$SRC/libraries

libraries() {
	mkdir -p "$LIBS/ready" "$LEND/pkgconfig"
	export PATH=$LEND:$PRE/gcc/bin:$PATH CC=$HOSTED-gcc CXX=$HOSTED-g++ CFLAGS="-O2 -g0" CXXFLAGS="-O2 -g0" LDFLAGS="-Wl,-O1,--as-needed"
	unset PKG_CONFIG_PATH PKG_CONFIG_LIBDIR
	cat > "$PRE/gcc/bin/$HOSTED-pkg-config" <<-X
		#!/bin/sh
		PKG_CONFIG_SYSROOT_DIR=$SYS PKG_CONFIG_LIBDIR=$SYS/usr/lib64/pkgconfig:$SYS/usr/share/pkgconfig exec $(command -v pkg-config) "\$@"
	X
	cat > "$LEND/native-pkg-config" <<-X
		#!/bin/sh
		PKG_CONFIG_LIBDIR=$LEND/pkgconfig exec $(command -v pkg-config) "\$@"
	X
	chmod +x "$PRE/gcc/bin/$HOSTED-pkg-config" "$LEND/native-pkg-config"
	cat > "$LIBS/cross.ini" <<-X
		[binaries]
		c = '$HOSTED-gcc'
		cpp = '$HOSTED-g++'
		ar = '$HOSTED-ar'
		strip = '$HOSTED-strip'
		pkg-config = '$HOSTED-pkg-config'
		llvm-config = '$PRE/llvm/bin/llvm-config'
		exe_wrapper = ['$SYS/lib64/ld-linux-x86-64.so.2', '--library-path', '$SYS/usr/lib64']
		[host_machine]
		system = 'linux'
		cpu_family = 'x86_64'
		cpu = 'x86_64'
		endian = 'little'
		[properties]
		needs_exe_wrapper = true
		ipc_rmid_deferred_release = true
	X
	printf "[binaries]\nc = 'gcc'\npkg-config = '%s'\n" "$LEND/native-pkg-config" > "$LIBS/native.ini"

	local pids=() p bad=0
	recipes
	for p in "${pids[@]}"; do wait "$p" || bad=1; done
	[ $bad = 0 ]
}

# lib NAME "WHAT IT NEEDS": builds it with the function make_NAME, once that is ready.
lib() {
	local name=$1 needs=$2 n
	[ -e "$LIBS/ready/$name" ] && return
	rm -f "$LIBS/ready/$name.failed"
	(
		for n in $needs; do
			until [ -e "$LIBS/ready/$n" ]; do
				[ -e "$LIBS/ready/$n.failed" ] && { touch "$LIBS/ready/$name.failed"; exit 1; }
				sleep 0.3
			done
		done
		t=$SECONDS
		# not "if ( make )": bash then ignores failures inside
		(set -e; "make_${name//[-+.]/_}") > "$OUT/logs/lib-$name.log" 2>&1 &
		if wait $!; then
			touch "$LIBS/ready/$name"; echo "$name: $((SECONDS - t)) s"
		else
			touch "$LIBS/ready/$name.failed"; echo "$name failed:"; tail -25 "$OUT/logs/lib-$name.log"; exit 1
		fi
	) &
	pids+=($!)
}

src() { echo "$SRC/$1"-[0-9]*; }

# a fresh folder to build in
room() { rm -rf "${LIBS:?}/$1"; mkdir -p "$LIBS/$1"; cd "$LIBS/$1"; }

conf() { # name, more options
	local n=$1 s; s=$(src "$n"); shift; room "$n"
	"$s/configure" -q --build=x86_64-pc-linux-gnu --host=$HOSTED --prefix=/usr --libdir=/usr/lib64 --sysconfdir=/etc \
		--localstatedir=/var --disable-static --enable-shared --disable-dependency-tracking "$@"
	make -s -j"$JOBS"
	make -s install DESTDIR="$SYS"
	rm -f "$SYS"/usr/lib64/*.la
}

mes() { mes_setup "$@"; at_home; mes_make; } # name, more options
# some look up where another one is installed, and would then search this PC's
# build folder on every other PC
at_home() {
	find . -maxdepth 3 -name '*config*.h' -exec sed -i "s|\"$SYS/usr|\"/usr|g; s|\"$SYS/etc|\"/etc|g" {} +
	sed -i "s|\(-D[A-Z0-9_]*=[\\\\]*\"\)$SYS/|\1/|g" build.ninja
}
mes_setup() {
	local n=$1 s; s=$(src "$n"); shift; room "$n"
	env -u CC -u CXX python3 "$(src meson)/meson.py" setup . "$s" --cross-file "$LIBS/cross.ini" --native-file "$LIBS/native.ini" --prefix=/usr \
		--libdir=lib64 --sysconfdir=/etc --localstatedir=/var --buildtype=plain -Db_ndebug=true --wrap-mode=nodownload "$@"
}
mes_make() {
	ninja -j"$JOBS"
	DESTDIR=$SYS python3 "$(src meson)/meson.py" install --no-rebuild > /dev/null
}

lend() { # programs from there that are needed here
	local p run
	for p in "$@"; do
		case $(head -c 2 "$SYS/usr/bin/$p") in
		'#!') run="python3 $SYS/usr/bin/$p" ;;
		*) run="$SYS/lib64/ld-linux-x86-64.so.2 --library-path $SYS/usr/lib64 $SYS/usr/bin/$p" ;;
		esac
		printf '#!/bin/sh\nexec %s "$@"\n' "$run" > "$LEND/$p"
		chmod +x "$LEND/$p"
	done
}

recipes() {
	# the common ones
	lib zlib ""
	lib libffi ""
	lib pcre2 ""
	lib expat ""
	lib libpng "zlib"
	lib libjpeg-turbo ""
	lib util-linux ""
	lib glib "zlib libffi pcre2"
	# text and pictures
	lib gperf ""
	lib freetype "zlib libpng"
	lib harfbuzz "glib freetype"
	lib fribidi ""
	lib fontconfig "gperf freetype expat"
	lib pixman ""
	lib cairo "pixman fontconfig glib libpng libXrender libXext libxcb"
	lib pango "fontconfig cairo harfbuzz fribidi"
	lib gdk-pixbuf "glib libpng libjpeg-turbo"
	# windows
	lib wayland "expat libffi"
	lib wayland-protocols "wayland"
	lib libxkbcommon "libxcb"
	lib xkeyboard-config ""
	lib xorgproto ""
	lib xcb-proto ""
	lib xtrans ""
	lib libXau "xorgproto"
	lib libxcb "libXau xcb-proto"
	lib libX11 "libxcb xtrans"
	lib libXext "libX11"
	lib libXfixes "libX11"
	lib libXrender "libX11"
	lib libXrandr "libXext libXrender"
	lib libXi "libXext libXfixes"
	lib libXcursor "libXrender libXfixes"
	lib libXcomposite "libXfixes"
	lib libXdamage "libXfixes"
	lib libXinerama "libXext"
	lib libXtst "libXi"
	lib libICE "xorgproto xtrans"
	lib libSM "libICE util-linux"
	lib libepoxy "libX11"
	lib libxshmfence "xorgproto"
	lib libXxf86vm "libXext"
	lib libXScrnSaver "libXext"
	lib libXft "libXrender fontconfig"
	lib libXpm "libX11"
	lib libXt "libX11 libSM"
	lib libXmu "libXt libXext"
	lib libXaw "libXmu libXpm"
	lib xcb-util "libxcb"
	lib xcb-util-image "xcb-util"
	lib xcb-util-keysyms "libxcb"
	lib xcb-util-renderutil "libxcb"
	lib xcb-util-wm "libxcb"
	lib xcb-util-cursor "xcb-util-image xcb-util-renderutil"
	# GTK, and what it brings along
	lib dbus "expat"
	lib at-spi2-core "glib dbus libXtst"
	lib gtk "pango gdk-pixbuf at-spi2-core libepoxy wayland-protocols libxkbcommon libXrandr libXcursor libXcomposite libXdamage libXinerama"
	# what browsers want on top
	lib alsa-lib ""
	lib nspr ""
	lib nss "nspr zlib"
	lib cups "zlib"
	lib eudev "gperf"
	lib libdrm ""
	# 3D graphics
	lib gmp ""
	lib libgpg-error ""
	lib e2fsprogs ""
	lib libglvnd "libXext"
	lib mesa-tools ""
	lib llvm ""
	lib mesa "llvm mesa-tools libglvnd libdrm wayland-protocols expat zlib libxshmfence libXxf86vm libXfixes libXrandr xcb-util-keysyms"
	# the X server
	lib nettle ""
	lib libfontenc "xorgproto zlib"
	lib libXfont2 "libfontenc xtrans"
	lib libxcvt ""
	lib libxkbfile "libX11"
	lib xkbcomp "libxkbfile"
	lib xwayland "mesa xkbcomp nettle libXfont2 libxcvt pixman libepoxy"
	# sound, as programs play it, and the films they show with it
	lib libsndfile ""
	lib pulseaudio "libsndfile glib"
	lib bluez "glib dbus"
	lib alsa-plugins "alsa-lib pulseaudio"
	lib ffmpeg ""
	# small ones that every system is said to have
	lib libusb ""
	lib libdatrie ""
	lib libthai "libdatrie"
	lib p11-kit "libffi"
	lib glu "libglvnd"
	lib libxcrypt ""
	# not a library, but many programs are started by a script for it
	lib bash ""
}

make_zlib() {
	room zlib; cp -r "$(src zlib)/." .
	CHOST=$HOSTED ./configure --prefix=/usr --libdir=/usr/lib64
	make -s -j"$JOBS"; make -s install DESTDIR="$SYS"; rm "$SYS/usr/lib64/libz.a"
}
make_libffi() { conf libffi --disable-docs --disable-multi-os-directory --disable-exec-static-tramp; }
make_pcre2() { conf pcre2 --enable-jit --disable-pcre2test-libreadline; }
make_expat() { conf expat --without-docbook --without-examples --without-tests; }
make_libpng() { conf libpng; }
make_libjpeg_turbo() {
	room libjpeg-turbo
	cmake "$(src libjpeg-turbo)" -DCMAKE_SYSTEM_NAME=Linux -DCMAKE_SYSTEM_PROCESSOR=x86_64 -DCMAKE_SYSROOT="$SYS" -DCMAKE_BUILD_TYPE=None \
		-DCMAKE_INSTALL_PREFIX=/usr -DCMAKE_INSTALL_LIBDIR=lib64 -DENABLE_STATIC=OFF -DWITH_TURBOJPEG=OFF -DWITH_JPEG8=ON -DWITH_SIMD=OFF > /dev/null
	make -s -j"$JOBS"; make -s install DESTDIR="$SYS"
}
make_util_linux() { conf util-linux --disable-all-programs --enable-libuuid --disable-nls --without-python --without-systemd; }
make_glib() {
	mes glib -Dselinux=disabled -Dlibmount=disabled -Dman-pages=disabled -Ddtrace=disabled -Dsystemtap=disabled -Dsysprof=disabled \
		-Dtests=false -Dnls=disabled -Dglib_debug=disabled -Dintrospection=disabled -Dlibelf=disabled
	lend glib-compile-resources glib-compile-schemas glib-genmarshal glib-mkenums gdbus-codegen
}
make_gperf() { # runs here, not there
	room gperf
	CC=gcc CXX=g++ "$(src gperf)/configure" -q --prefix="$PRE/host"
	make -s -j"$JOBS"; cp src/gperf "$LEND/"
}
make_freetype() { mes freetype -Dbrotli=disabled -Dbzip2=disabled -Dharfbuzz=disabled -Dpng=enabled -Dzlib=system -Dtests=disabled; }
make_harfbuzz() {
	mes harfbuzz -Dglib=enabled -Dgobject=disabled -Dcairo=disabled -Dicu=disabled -Dfreetype=enabled -Dtests=disabled -Dintrospection=disabled \
		-Ddocs=disabled -Dutilities=disabled -Dbenchmark=disabled -Draster=disabled -Dvector=disabled -Dgpu=disabled
}
make_fribidi() { mes fribidi -Ddocs=false -Dbin=false -Dtests=false; }
make_fontconfig() { mes fontconfig -Ddoc=disabled -Dnls=disabled -Dtests=disabled -Dcache-build=disabled -Dxml-backend=expat -Dcache-dir=/var/cache/fontconfig; }
make_pixman() { mes pixman -Dtests=disabled -Ddemos=disabled -Dgtk=disabled -Dlibpng=disabled -Dopenmp=disabled; }
make_cairo() { mes cairo -Dtests=disabled -Dgtk2-utils=disabled -Dspectre=disabled -Dsymbol-lookup=disabled -Dlzo=disabled -Dxlib=enabled -Dxcb=enabled; }
make_pango() { mes pango -Dintrospection=disabled -Dbuild-testsuite=false -Dbuild-examples=false -Dsysprof=disabled -Dlibthai=disabled -Dxft=disabled; }
make_gdk_pixbuf() {
	mes gdk-pixbuf -Dglycin=disabled -Dtiff=disabled -Dothers=disabled -Dandroid=disabled -Dbuiltin_loaders=all -Dintrospection=disabled -Dman=false \
		-Dtests=false -Dinstalled_tests=false -Dgio_sniffing=false -Dthumbnailer=disabled
	lend gdk-pixbuf-pixdata
}
make_wayland() {
	# First the program that turns descriptions into code, then the rest with its help.
	local s v; s=$(src wayland) v=${s##*-}; room wayland
	sed "s/@WAYLAND_VERSION@/$v/; s/@WAYLAND_VERSION_[A-Z]*@/0/" "$s/src/wayland-version.h.in" > wayland-version.h
	$CC $CFLAGS -DHAVE_STRNDUP -o "$SYS/usr/bin/wayland-scanner" -I. -I"$s/src" "$s"/src/{scanner,wayland-util}.c -lexpat
	lend wayland-scanner
	printf 'wayland_scanner=%s\nName: wayland-scanner\nDescription: -\nVersion: %s\n' "$LEND/wayland-scanner" "$v" > "$LEND/pkgconfig/wayland-scanner.pc"
	mes wayland -Dtests=false -Ddocumentation=false -Ddtd_validation=false
}
make_wayland_protocols() { mes wayland-protocols -Dtests=false; }
make_libxkbcommon() {
	ln -sfn "$(echo "$SRC"/libxkbcommon-xkbcommon-*)" "$SRC/libxkbcommon-1"
	mes libxkbcommon -Denable-tools=false -Denable-x11=true -Denable-docs=false -Denable-wayland=false -Denable-xkbregistry=false -Denable-bash-completion=false
}

make_xkeyboard_config() { mes xkeyboard-config -Dcompat-rules=true -Dxorg-rules-symlinks=false -Dnls=false; }

xorg() { local n=$1; shift; conf "$n" --disable-specs --without-xmlto --without-fop --disable-malloc0returnsnull "$@"; }
make_xorgproto() { conf xorgproto; }
make_xcb_proto() { conf xcb-proto; }
make_xtrans() { xorg xtrans; }
make_libXau() { xorg libXau; }
make_libxcb() {
	export XCBPROTO_XCBINCLUDEDIR=$SYS/usr/share/xcb XCBPROTO_XCBPYTHONDIR; XCBPROTO_XCBPYTHONDIR=$(dirname "$(find "$SYS/usr" -type d -name xcbgen | head -1)")
	xorg libxcb --disable-devel-docs --without-doxygen
}
make_libX11() { xorg libX11 CC_FOR_BUILD=gcc CFLAGS_FOR_BUILD=-O1 LDFLAGS_FOR_BUILD= CPPFLAGS_FOR_BUILD=; }
make_libXext() { xorg libXext; }
make_libXfixes() { xorg libXfixes; }
make_libXrender() { xorg libXrender; }
make_libXrandr() { xorg libXrandr; }
make_libXi() { xorg libXi; }
make_libXcursor() { xorg libXcursor; }
make_libXcomposite() { xorg libXcomposite; }
make_libXdamage() { xorg libXdamage; }
make_libXinerama() { xorg libXinerama; }
make_libXtst() { xorg libXtst; }
make_libICE() { xorg libICE; }
make_libSM() { xorg libSM --with-libuuid; }
make_libxshmfence() { xorg libxshmfence --with-shared-memory-dir=/dev/shm; }
make_libXxf86vm() { xorg libXxf86vm; }
make_libXScrnSaver() { xorg libXScrnSaver; }
make_libXft() { xorg libXft; }
make_libXpm() { xorg libXpm --disable-open-zfile ac_cv_search_gettext=no; }
make_libXt() { xorg libXt CC_FOR_BUILD=gcc CFLAGS_FOR_BUILD=-O1; }
make_libXmu() { xorg libXmu; }
make_libXaw() { xorg libXaw --disable-xaw6; }
make_xcb_util() { xorg xcb-util; }
make_xcb_util_image() { xorg xcb-util-image; }
make_xcb_util_keysyms() { xorg xcb-util-keysyms; }
make_xcb_util_renderutil() { xorg xcb-util-renderutil; }
make_xcb_util_wm() { xorg xcb-util-wm; }
make_xcb_util_cursor() { xorg xcb-util-cursor; }
make_libepoxy() {
	# only descriptions of EGL, for programs that bring or find their own graphics driver
	cp -r "$(src mesa)"/include/{EGL,KHR} "$SYS/usr/include/"
	mes libepoxy -Dtests=false -Dglx=yes -Degl=yes -Dx11=true
}

# with the bus itself: it lets a program that is started twice find its first copy
make_dbus() { mes dbus -Dmessage_bus=true -Duser_session=false -Depoll=enabled -Dinotify=disabled -Dtools=false -Dmodular_tests=disabled -Dinstalled_tests=false -Dsystemd=disabled -Dselinux=disabled -Dapparmor=disabled \
	-Dlibaudit=disabled -Dx11_autolaunch=disabled -Ddoxygen_docs=disabled -Dducktype_docs=disabled -Dqt_help=disabled -Dxml_docs=disabled; }
make_at_spi2_core() { mes at-spi2-core -Dintrospection=disabled -Ddocs=false -Duse_systemd=false -Dx11=enabled -Dgtk2_atk_adaptor=false -Ddbus_daemon=/usr/bin/dbus-daemon; }
make_gtk() { mes gtk -Dintrospection=false -Ddemos=false -Dexamples=false -Dtests=false -Dman=false -Dgtk_doc=false -Dprint_backends=file -Dx11_backend=true -Dwayland_backend=true; }

make_alsa_lib() { conf alsa-lib --disable-python --disable-topology --disable-ucm --without-debug; }
make_nspr() {
	room nspr; HOST_CC=gcc HOST_CFLAGS=-O1 HOST_LDFLAGS= "$(src nspr)/nspr/configure" --build=x86_64-pc-linux-gnu --host=$HOSTED --target=$HOSTED \
		--prefix=/usr --libdir=/usr/lib64 --with-mozilla --with-pthreads --enable-64bit --enable-optimize --disable-debug
	make -s -j"$JOBS"; make -s install DESTDIR="$SYS"; rm -f "$SYS"/usr/lib64/lib{nspr4,plc4,plds4}.a
}
make_nss() {
	room nss; cp -r "$(src nss)/nss" .
	make -s -j"$JOBS" -C nss all BUILD_OPT=1 USE_64=1 OS_TEST=x86_64 CROSS_COMPILE=1 NATIVE_CC=gcc CC=$HOSTED-gcc CCC=$HOSTED-g++ RANLIB=$HOSTED-ranlib \
		NSPR_INCLUDE_DIR="$SYS/usr/include/nspr" NSPR_LIB_DIR="$SYS/usr/lib64" USE_SYSTEM_ZLIB=1 ZLIB_LIBS=-lz NSS_ENABLE_WERROR=0 NSS_DISABLE_GTESTS=1 XCFLAGS="-g0"
	cp -L dist/*/lib/lib{nss3,nssutil3,smime3,ssl3,softokn3,freebl3,freeblpriv3,nssckbi}.so "$SYS/usr/lib64/"
	cp -L dist/*/lib/libsqlite3.so "$SYS/usr/lib64/"
}
make_cups() {
	room cups; cp -r "$(src cups)/." .
	./configure --build=x86_64-pc-linux-gnu --host=$HOSTED --prefix=/usr --libdir=/usr/lib64 --sysconfdir=/etc --localstatedir=/var --with-components=libcups \
		--with-tls=no --disable-gssapi --disable-dbus --with-dnssd=no --without-systemd --disable-libusb --disable-static --with-dsoflags= --disable-debug
	make -s -j"$JOBS" -C cups libcups.so.2; cp cups/libcups.so.2 "$SYS/usr/lib64/"
}
make_eudev() {
	conf eudev --disable-programs --disable-blkid --disable-kmod --disable-selinux --disable-manpages --disable-hwdb --disable-introspection --with-rootlibdir=/usr/lib64
}
make_libdrm() { mes libdrm -Dintel=disabled -Dradeon=disabled -Damdgpu=disabled -Dnouveau=disabled -Dvmwgfx=disabled -Dcairo-tests=disabled -Dman-pages=disabled -Dvalgrind=disabled -Dtests=false; }
# Small ones that AppImages leave out, because every other Linux has them.
make_gmp() { CFLAGS="$CFLAGS -std=gnu17" conf gmp; } # its checks are older than C23
make_libgpg_error() { conf libgpg-error --disable-doc --disable-tests --disable-languages; }
make_e2fsprogs() { # only what puts the errors of Kerberos into words
	room e2fsprogs
	"$(src e2fsprogs)/configure" -q --build=x86_64-pc-linux-gnu --host="$HOSTED" --prefix=/usr --libdir=/usr/lib64 --enable-elf-shlibs --disable-nls
	make -s -C util subst; make -s -C lib/et -j"$JOBS"
	make -s -C lib/et install DESTDIR="$SYS"
}
make_libglvnd() {
	ln -sfn "$(echo "$SRC"/libglvnd-v*)" "$SRC/libglvnd-1"
	mes libglvnd -Dx11=enabled -Dglx=enabled -Dgles1=false
}
make_mesa_tools() { # run here, not there: they turn small programs for the graphics chip into its language
	room mesa-tools
	env -u CC -u CXX -u CFLAGS -u CXXFLAGS -u LDFLAGS python3 "$(src meson)/meson.py" setup . "$(src mesa)" --buildtype=release --wrap-mode=nodownload \
		-Dplatforms= -Dgallium-drivers= -Dvulkan-drivers= -Dvideo-codecs= -Dopengl=false -Dgles1=disabled -Dgles2=disabled -Dglx=disabled -Degl=disabled -Dgbm=disabled \
		-Dglvnd=disabled -Dllvm=enabled -Dmesa-clc=enabled -Dinstall-mesa-clc=true -Dshader-cache=disabled -Dxmlconfig=disabled -Dzstd=disabled -Dlibunwind=disabled -Dvalgrind=disabled
	ninja -j"$JOBS" src/compiler/clc/mesa_clc src/compiler/spirv/vtn_bindgen2
	cp src/compiler/clc/mesa_clc src/compiler/spirv/vtn_bindgen2 "$LEND/"
}
make_llvm() { # turns what programs want drawn into code for the processor, where there is no driver for the graphics chip
	local s common; s=$(src llvm)
	ln -sfn "$(src cmake)" "$SRC/cmake"; ln -sfn "$(src third-party)" "$SRC/third-party" # where it looks for them
	common=(-G Ninja "$s" -DCMAKE_BUILD_TYPE=MinSizeRel -DLLVM_TARGETS_TO_BUILD=X86 -DLLVM_ENABLE_RTTI=ON
		-DLLVM_INCLUDE_{TESTS,EXAMPLES,BENCHMARKS,DOCS}=OFF -DLLVM_ENABLE_{ZLIB,ZSTD,LIBXML2,LIBEDIT,LIBPFM,CURL,HTTPLIB,FFI,BINDINGS,PLUGINS}=OFF)
	room llvm; mkdir here there; rm -rf "$PRE/llvm"; mkdir -p "$PRE/llvm/bin" "$PRE/llvm/lib"
	# its own tools, to run here
	env -u CC -u CXX -u CFLAGS -u CXXFLAGS -u LDFLAGS cmake -B here "${common[@]}"
	ninja -C here -j"$JOBS" llvm-tblgen llvm-min-tblgen llvm-config
	cmake -B there "${common[@]}" -DCMAKE_SYSTEM_NAME=Linux -DCMAKE_SYSTEM_PROCESSOR=x86_64 -DCMAKE_SYSROOT="$SYS" -DLLVM_NATIVE_TOOL_DIR="$PWD/here/bin" \
		-DLLVM_HOST_TRIPLE=x86_64-unknown-linux-gnu -DCMAKE_INSTALL_PREFIX="$PRE/llvm"
	ninja -C there -j"$JOBS" LLVM{Core,BitWriter,MCJIT,Interpreter,MCDisassembler,ScalarOpts,TransformUtils,InstCombine,Coroutines,LTO} \
		LLVMX86{CodeGen,AsmParser,Desc,Disassembler,Info} install-llvm-headers
	cp there/lib/libLLVM*.a "$PRE/llvm/lib/"; cp here/bin/llvm-config "$PRE/llvm/bin/"
	# the parts left out must be there too, or it refuses to answer. So they are, empty
	{ "$PRE/llvm/bin/llvm-config" --link-static --libs all 2>&1 || true; } | sed -n 's/.*missing: //p' | xargs -rn1 "$HOSTED-ar" qc
	rm -rf here there # 2 GB
}
make_mesa() {
	mes mesa -Dplatforms=wayland,x11 -Dgallium-drivers=crocus,iris,virgl,llvmpipe -Dvulkan-drivers= -Dvideo-codecs= -Dglx=dri -Degl=enabled -Dgbm=enabled \
		-Dglvnd=enabled -Dgles1=disabled -Dgles2=enabled -Dllvm=enabled -Dshared-llvm=disabled -Dmesa-clc=system -Dprecomp-compiler=system -Dxmlconfig=enabled -Dexpat=enabled \
		-Dzstd=disabled -Dlibunwind=disabled -Dlmsensors=disabled -Dvalgrind=disabled -Dspirv-tools=disabled
}
# Starts by itself when a program asks for it, and draws into the windows of our own desktop.
make_xwayland() {
	mes_setup xwayland -Dxvfb=false -Dxwayland_ei=false -Dlibdecor=false -Dxdmcp=false -Dxdm-auth-1=false -Dipv6=false -Dsystemd_notify=false \
		-Dxselinux=false -Dglamor=true -Dglx=true -Dglx_dri=true -Ddri3=true -Dsha1=libnettle -Dlibunwind=false -Ddocs=false -Ddevel-docs=false -Ddocs-pdf=false \
		-Dxkb_dir=/usr/share/X11/xkb -Dxkb_bin_dir=/usr/bin -Dxkb_output_dir=/run/user -Ddefault_font_path=built-ins -Dvendor_name=Candor -Dvendor_name_short=Candor
	# where it finds what draws in 3D once it is on a PC, instead of here
	sed -i "s|\"$SYS/usr/lib64/dri\"|\"/usr/lib64/dri\"|" include/dix-config.h; grep -q '"/usr/lib64/dri"' include/dix-config.h
	mes_make
}
make_libusb() { conf libusb --disable-udev; }
make_libdatrie() { conf libdatrie --disable-doxygen-doc; }
make_libthai() { # its list of words is made with a tool from the one above
	room libthai; mkdir -p "$LEND"
	printf '#!/bin/sh\nexec "%s" --library-path "%s" "%s" "$@"\n' "$SYS/lib64/ld-linux-x86-64.so.2" "$SYS/usr/lib64" "$SYS/usr/bin/trietool" > "$LEND/trietool"
	chmod 755 "$LEND/trietool"
	TRIETOOL=$LEND/trietool conf libthai --disable-doxygen-doc
}
make_p11_kit() { mes p11-kit -Dtrust_module=disabled -Dsystemd=disabled -Dman=false -Dnls=false -Dgtk_doc=false -Dtest=false -Dbash_completion=disabled; }
make_glu() { mes glu -Dgl_provider=glvnd; }
make_libxcrypt() { conf libxcrypt --enable-obsolete-api=glibc --disable-werror; }
# Talks to Bluetooth devices. Not a library, but it needs some. The music goes
# past it, and what no PC of this kind has is left out.
make_bluez() {
	local x opts=(); for x in bap bass mcp ccp vcp micp csip tmap gmap asha network cups obex client tools monitor udev systemd manpages datafiles; do opts+=("--disable-$x"); done
	CPPFLAGS="-ffile-prefix-map=$(src bluez)/=" conf bluez "${opts[@]}" --localstatedir=/data --with-dbusconfdir=/etc --with-dbussystembusdir=/usr/share/dbus-1/system-services --with-dbussessionbusdir=/usr/share/dbus-1/services
}
make_nettle() { # goes into the server, as it needs one function
	conf nettle --disable-public-key --disable-shared --enable-static --disable-documentation --disable-openssl --disable-assembler
}
make_libfontenc() { xorg libfontenc; }
make_libXfont2() { xorg libXfont2 --disable-freetype --disable-bdfformat --disable-pcfformat --disable-snfformat --disable-fc; }
make_libxcvt() { mes libxcvt; }
make_libxkbfile() { mes libxkbfile; }
make_xkbcomp() { xorg xkbcomp; }
make_libsndfile() { CFLAGS="$CFLAGS -std=gnu17" conf libsndfile --disable-external-libs --disable-mpeg --disable-alsa --disable-sqlite --disable-full-suite --disable-octave; }
# Only what programs speak to a sound server with. The server is our own.
make_pulseaudio() {
	mes pulseaudio -Ddaemon=false -Dclient=true -Ddoxygen=false -Dman=false -Dtests=false -Dglib=enabled -Ddbus=disabled -Dx11=disabled -Dalsa=disabled -Dasyncns=disabled \
		-Dgtk=disabled -Dopenssl=disabled -Dspeex=disabled -Dfftw=disabled -Dgsettings=disabled -Davahi=disabled -Dsystemd=disabled -Dvalgrind=disabled -Dbashcompletiondir=no -Dzshcompletiondir=no
}
# Programs that speak to the sound chip directly end up at the server as well.
make_alsa_plugins() {
	conf alsa-plugins --enable-pulseaudio --disable-jack --disable-usbstream --disable-mix --disable-samplerate --disable-oss --disable-a52 --disable-lavrate --disable-libav \
		--disable-arcamav --disable-aaf --disable-maemo-plugin --without-speex
}
# The film and sound formats that browsers leave to the system.
make_ffmpeg() {
	room ffmpeg
	env -u CC -u CXX -u CFLAGS -u CXXFLAGS -u LDFLAGS "$(src ffmpeg)/configure" --enable-cross-compile --cross-prefix=$HOSTED- --pkg-config=false --arch=x86_64 --target-os=linux \
		--prefix=/usr --libdir=/usr/lib64 --shlibdir=/usr/lib64 --enable-shared --disable-static --disable-programs --disable-doc --disable-debug --disable-autodetect \
		--disable-av{device,format,filter} --disable-sw{scale,resample} --disable-network --disable-everything --enable-decoder=h264,hevc,aac,aac_latm --enable-parser=h264,hevc,aac,aac_latm
	make -s -j"$JOBS"; make -s install DESTDIR="$SYS"
}
make_bash() {
	conf bash --without-bash-malloc --disable-nls --without-installed-readline CC_FOR_BUILD=gcc CFLAGS_FOR_BUILD="-O1 -std=gnu17" bash_cv_termcap_lib=gnutermcap
}

# What programs need while they run, from $SYS into the image. Headers, static
# libraries and tools stay behind.
shared() {
	local r=$1 l=$1/usr/lib64 f n d
	local PATH=$PRE/gcc/bin:$PATH
	mkdir -p "$l" "$r/lib64" "$r"/usr/share/{fonts,alsa,X11/locale,glib-2.0/schemas}
	for f in "$SYS"/usr/lib64/*.so*; do
		# some are notes for the compiler, not libraries
		[ -f "$f" ] && [ ! -L "$f" ] && [ "$(head -c 4 "$f" | tail -c 3)" = ELF ] || continue
		# known to programs by the name that it has inside
		n=$($HOSTED-objdump -p "$f" | awk '$1 == "SONAME" { print $2 }')
		n=${n:-${f##*/}}
		case $n in
		# for finding mistakes in programs, for other systems, or not asked for by anyone
		libmemusage* | libpcprofile* | libc_malloc_debug* | libnss_compat* | libnss_db* | libnss_hesiod* | libnsl* | libthread_db*) continue ;;
		libpcre2-16* | libpcre2-32* | libpcre2-posix* | libcairo-script* | libgmpxx* | libharfbuzz-subset* | libgirepository* | libhistory* | libreadline*) continue ;;
		libxcb-dbe* | libxcb-xf86dri* | libxcb-xvmc*) continue ;;
		esac
		$HOSTED-strip --strip-unneeded -o "$l/$n" "$f"
		chmod 755 "$l/$n"
	done
	mv "$l/ld-linux-x86-64.so.2" "$r/lib64/" 2> /dev/null || $HOSTED-strip --strip-unneeded -o "$r/lib64/ld-linux-x86-64.so.2" "$SYS/lib64/ld-linux-x86-64.so.2"
	chmod 755 "$r/lib64/ld-linux-x86-64.so.2"
	# converting text from other encodings, except those of mainframes
	mkdir -p "$l/gconv"
	for f in "$SYS"/usr/lib64/gconv/*.so; do
		case ${f##*/} in IBM* | EBCDIC* | CP1[01][0-9][0-9]*) continue ;; esac
		$HOSTED-strip --strip-unneeded -o "$l/gconv/${f##*/}" "$f"
	done
	for d in gtk-3.0/3.0.0/printbackends gbm pulseaudio alsa-lib; do
		mkdir -p "$l/$d"; for f in "$SYS/usr/lib64/$d"/*.so; do $HOSTED-strip --strip-unneeded -o "$l/$d/${f##*/}" "$f"; done
	done

	rm "$l"/pulseaudio/libpulsedsp.so "$l"/alsa-lib/*_conf_pulse.so
	# what programs for X11 draw to, what reads the keyboard for it, and what it
	# asks about the ways to draw in 3D when the processor does that
	for f in bash dbus-daemon Xwayland xkbcomp; do $HOSTED-strip -o "$r/bin/$f" "$SYS/usr/bin/$f"; chmod 755 "$r/bin/$f"; done
	$HOSTED-strip -o "$r/sbin/bluetoothd" "$SYS/usr/libexec/bluetooth/bluetoothd"; chmod 755 "$r/sbin/bluetoothd"
	if grep -rlE "$SYS/(usr/(share|lib)|etc|var)" "$l" "$r/bin" "$r/sbin/bluetoothd" | sed 's|^|looks for files in the build folder: |' | grep .; then return 1; fi
	# starts whatever opens a file, for programs that have one opened
	mkdir -p "$r/usr/libexec"; $HOSTED-strip -o "$r/usr/libexec/gio-launch-desktop" "$SYS/usr/libexec/gio-launch-desktop"; chmod 755 "$r/usr/libexec/gio-launch-desktop"
	mkdir -p "$l/dri"; $HOSTED-strip --strip-unneeded -o "$l/dri/swrast_dri.so" "$SYS/usr/lib64/dri/libdril_dri.so"; chmod 755 "$l/dri/swrast_dri.so"
	# which programs need the graphics driver to behave differently, and who draws
	mkdir -p "$r/usr/share/glvnd/egl_vendor.d"; cp "$SYS"/usr/share/glvnd/egl_vendor.d/*.json "$r/usr/share/glvnd/egl_vendor.d/"
	cp -r "$SYS/usr/share/drirc.d" "$r/usr/share/"
	cp -r "$SYS"/usr/share/alsa/{alsa.conf,cards,pcm} "$r/usr/share/alsa/"
	cp -r "$SYS"/usr/share/X11/locale/{C,en_US.UTF-8,compose.dir,locale.alias,locale.dir} "$r/usr/share/X11/locale/"
	# Programs get the keyboard from the desktop, but some make up their mind about a
	# standard one before that. So the American one, without those of other countries.
	d=$r/usr/share/X11/xkb; mkdir -p "$d/rules" "$d/symbols"
	cp -r "$SYS"/usr/share/xkeyboard-config-2/{compat,keycodes,types} "$d/"
	cp "$SYS"/usr/share/xkeyboard-config-2/rules/{evdev,base} "$d/rules/"
	cp "$SYS"/usr/share/xkeyboard-config-2/symbols/{us,pc,????*} "$d/symbols/" 2> /dev/null || true # leaves out folders
	mkdir -p "$d/geometry"; cp "$SYS/usr/share/xkeyboard-config-2/geometry/pc" "$d/geometry/" # X servers do not start without a picture of one
	# how to tell what is in a file, for programs that open pictures and documents
	d=$OUT/mime; rm -rf "$d"; mkdir -p "$d/packages" "$r/usr/share/mime"
	cp "$(src shared-mime-info)/data/freedesktop.org.xml.in" "$d/packages/freedesktop.org.xml"
	update-mime-database "$d" > /dev/null 2>&1; cp "$d/mime.cache" "$r/usr/share/mime/"
	# the language "C", with letters of all languages
	mkdir -p "$l/locale"
	I18NPATH=$SYS/usr/share/i18n "$SYS/lib64/ld-linux-x86-64.so.2" --library-path "$SYS/usr/lib64" "$SYS/usr/bin/localedef" --no-archive --prefix="$r" \
		-i C -f UTF-8 C.UTF-8
	mkdir -p "$r/usr/lib"; ln -s ../lib64/locale "$r/usr/lib/locale" # where programs with their own C library look
	cp "$SYS"/usr/share/glib-2.0/schemas/*.xml "$r/usr/share/glib-2.0/schemas/"
	"$LEND/glib-compile-schemas" "$r/usr/share/glib-2.0/schemas"
	rm "$r"/usr/share/glib-2.0/schemas/*.xml
	cp userland/assets/fonts/*.ttf "$r/usr/share/fonts/"
	python3 -I tools/system-data.py "$r" "$SYS/usr/lib64/gconv" "$(src nss)/nss/lib/ckfw/builtins/certdata.txt" userland/assets/zones.tsv
}

# The licences of all of the above, by the names in sources.txt.
shared_licences() {
	local name rest n f found
	while read -r name rest; do
		case $name in '# Only needed to build'*) break ;; ''|'#'*) continue ;; esac
		n=${name%-*} found=
		for f in "$SRC/$name"/{COPYING*,LICEN[SC]E*,COPYRIGHT*,NOTICE*} "$SRC/$name"/{nss/COPYING,nspr/LICENSE,docs/license.rst,licenses/MIT,licenses/SGI-B-2.0,licenses/BSL-1.0,licenses/Apache-2.0,docs/FTL.TXT,Documentation/licenses/COPYING.BSD-3-Clause}; do
			[ -f "$f" ] || continue
			{ echo "=== ${f#"$SRC/"}"; cat "$f"; echo; } >> "$1/$n.txt"; found=1
		done
		# these say it at the top of their source instead
		for f in "$SRC/$name"/{xf86drm.c,src/gbm/main/gbm.c,include/GL/glu.h}; do
			[ -f "$f" ] || continue
			{ echo "=== ${f#"$SRC/"}"; sed '/^#include/Q' "$f"; } >> "$1/$n.txt"; found=1
		done
		# and this one in its description
		[ $n = libglvnd ] && { sed -n '/^libglvnd itself/,$p' "$SRC/$name/README.md" > "$1/$n.txt"; [ -s "$1/$n.txt" ] && found=1; }
		[ $found ] || { echo "No licence found for $name" >&2; return 1; }
	done < <(sed -n '/^# Shared libraries/,/^# Only needed to build/p' sources.txt | grep -v '^#')
}
