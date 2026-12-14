# Aqua DE —— FreeBSD ports 草稿
#
# 落地方式（与方案 §5 对应）：
#   1) 在仓库根生成源码包：
#        git archive --format=tar.gz --prefix=aqua-de-0.1.0/ \
#            -o /usr/ports/distfiles/aqua-de-0.1.0.tar.gz freebsd-port
#   2) 把本目录拷进 ports 树：
#        cp -R packaging/freebsd /usr/ports/x11-wm/aqua-de
#   3) make makesum && make stage
#
# 正式提交 ports 之前要把 NO_CHECKSUM 去掉，改成 USE_GITHUB 的官方源
# （GH_ACCOUNT=qiliangkeji GH_PROJECT=aqua-de GH_TAGNAME=<tag>），
# 并让上游在 GitHub Releases 挂出源码包，否则 makesum 无从取值。

PORTNAME=	aqua-de
DISTVERSION=	0.1.0
CATEGORIES=	x11-wm
COMMENT=	macOS 风格 Wayland 桌面（Aqua 外壳 + Aqua 装饰版 niri）
WWW=		https://github.com/qiliangkeji/aqua-de

LICENSE=	MIT
LICENSE_FILE=	${WRKSRC}/LICENSE

# 本地快照包：源码来自 `git archive`，没有可校验的远端地址。
# 提交 ports 前替换为 USE_GITHUB 并删除这一行。
NO_CHECKSUM=	yes
MASTER_SITES=	# 源码包由使用方放入 ${DISTDIR}
DISTFILES=	${DISTNAME}${EXTRACT_SUFX}
EXTRACT_SUFX=	.tar.gz

BUILD_DEPENDS=	${LOCALBASE}/bin/cargo:lang/rust \
		${LOCALBASE}/bin/pkgconf:devel/pkgconf
LIB_DEPENDS=	libwayland-client.so:graphics/wayland \
		libxkbcommon.so:x11/libxkbcommon \
		libudev.so:devel/libudev-devd \
		libinput.so:x11/libinput \
		libseat.so:sysutils/seatd \
		libdbus-1.so:devel/dbus \
		libfontconfig.so:x11-fonts/fontconfig \
		libfreetype.so:print/freetype2

USES=		pkgconfig

# 复现/打包机已有源码树时，用 AQUA_SRC=/path/to/aqua-de 跳过解包，
# 直接在这棵树上增量编译（默认仍是 WRKDIR 里解出来的源码）。
AQUA_SRC?=	${WRKDIR}/${DISTNAME}
WRKSRC=	${AQUA_SRC}

# 编译期：cargo 直接跑在源码树上（不走 USES=cargo 的 vendor 流程，因为
# 顶层 Cargo.toml 有 4 个 git 依赖，vendor 会破坏它们的 rev 固定）。
# CARGO_HOME 默认指向 ${WRKDIR}/cargo-home；CI/打包机可以覆盖成预热的
# 缓存目录，再配合 CARGO_NET_OFFLINE=yes 做离线构建。
AQUA_CARGO_HOME?=	${WRKDIR}/cargo-home
AQUA_CARGO_TARGET_DIR?=	${WRKDIR}/target
MAKE_ENV+=	CARGO_HOME=${AQUA_CARGO_HOME} \
		CARGO_TARGET_DIR=${AQUA_CARGO_TARGET_DIR} \
		CARGO_NET_OFFLINE=${AQUA_CARGO_OFFLINE}

# 默认允许联网取 crates.io；离线打包时 make AQUA_CARGO_OFFLINE=yes。
AQUA_CARGO_OFFLINE?=	no

# libdisplay-info-sys 要求 C 库 < 0.4；系统装的是 0.4 时需要把 0.3 的 .pc
# 目录塞进 PKG_CONFIG_PATH（见 docs/freebsd.md「libdisplay-info 0.3」）。
.if defined(AQUA_PKG_CONFIG_PATH)
MAKE_ENV+=	PKG_CONFIG_PATH=${AQUA_PKG_CONFIG_PATH}
.endif

do-build:
	@cd ${WRKSRC} && ${SETENV} ${MAKE_ENV} ${LOCALBASE}/bin/cargo build --release \
		--workspace --exclude aqua-uinject
	@cd ${WRKSRC}/compositor/niri && ${SETENV} ${MAKE_ENV} \
		CARGO_TARGET_DIR=${AQUA_CARGO_TARGET_DIR}/niri \
		${LOCALBASE}/bin/cargo build --release --no-default-features --features dbus

do-install:
	${MKDIR} ${STAGEDIR}${PREFIX}/bin
.for bin in aqua-shell aqua-indexd aqua-mountd aqua-logind
	${INSTALL_PROGRAM} ${AQUA_CARGO_TARGET_DIR}/release/${bin} \
		${STAGEDIR}${PREFIX}/bin/
.endfor
	${INSTALL_PROGRAM} ${AQUA_CARGO_TARGET_DIR}/niri/release/niri \
		${STAGEDIR}${PREFIX}/bin/aqua-niri
.for script in aqua-session aqua-shell-guard aqua-useradd
	${INSTALL_SCRIPT} ${WRKSRC}/tools/${script} ${STAGEDIR}${PREFIX}/bin/
.endfor
	${INSTALL_SCRIPT} ${WRKSRC}/packaging/aqua-niri-session \
		${STAGEDIR}${PREFIX}/bin/
	${MKDIR} ${STAGEDIR}${PREFIX}/share/aqua/niri
	${INSTALL_DATA} ${WRKSRC}/niri-config/config.kdl \
		${STAGEDIR}${PREFIX}/share/aqua/niri/config.kdl
	${MKDIR} ${STAGEDIR}${PREFIX}/share/wayland-sessions
	${INSTALL_DATA} ${FILESDIR}/aqua.desktop \
		${STAGEDIR}${PREFIX}/share/wayland-sessions/aqua.desktop
	${MKDIR} ${STAGEDIR}${PREFIX}/share/xdg-desktop-portal/portals
	${INSTALL_DATA} ${WRKSRC}/tools/portal/aqua.portal \
		${STAGEDIR}${PREFIX}/share/xdg-desktop-portal/portals/
	${MKDIR} ${STAGEDIR}${PREFIX}/etc/xdg/xdg-desktop-portal
	${INSTALL_DATA} ${WRKSRC}/tools/portal/niri-portals.conf \
		${STAGEDIR}${PREFIX}/etc/xdg/xdg-desktop-portal/
	${MKDIR} ${STAGEDIR}${PREFIX}/etc/rc.d
	${INSTALL_SCRIPT} ${FILESDIR}/aqua_mountd.in \
		${STAGEDIR}${PREFIX}/etc/rc.d/aqua_mountd

.include <bsd.port.mk>