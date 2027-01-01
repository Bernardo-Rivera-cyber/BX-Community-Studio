#!/bin/sh
set -eu
root=dist/deb
rm -rf dist && mkdir -p "$root/DEBIAN" "$root/usr/bin" "$root/usr/share/applications"
install -m755 target/release/bx-community-studio "$root/usr/bin/bx-community-studio"
cat > "$root/usr/share/applications/bx-community-studio.desktop" <<END
[Desktop Entry]
Type=Application
Name=BX Community Studio
Exec=bx-community-studio
Categories=Game;
Terminal=false
END
cat > "$root/DEBIAN/control" <<END
Package: bx-community-studio
Version: 0.1.0
Architecture: amd64
Maintainer: BX Community
Depends: libc6, libfontconfig1, libxkbcommon0, libxkbcommon-x11-0, libx11-6, libx11-xcb1, libxcursor1, libxrandr2, libxi6, libwayland-client0, libgl1, xdg-utils
Description: Launcher de BX Community Studio
END
dpkg-deb --root-owner-group --build "$root" dist/BX-Community-Studio-linux-amd64.deb
tar -czf dist/BX-Community-Studio-linux-x86_64.tar.gz -C target/release bx-community-studio
