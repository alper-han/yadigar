%global debug_package %{nil}
%global _build_id_links none
Name: yadigar
Version: %{yadigar_version}
Release: 1.%{yadigar_dist}
Summary: Private, session-first clipboard history for Wayland and X11
License: MIT OR Apache-2.0
URL: https://github.com/alper-han/yadigar
Requires: bash, hicolor-icon-theme, shared-mime-info
%if 0%{?suse_version}
Requires: libgtk-4-1 >= 4.18
Requires: libgtk4-layer-shell0 >= 1
Requires: libglib-2_0-0 >= 2.80
Requires: librsvg-2-2, glycin-loaders
%else
Requires: gtk4 >= 4.18
Requires: gtk4-layer-shell >= 1
Requires: glib2 >= 2.80
Requires: librsvg2, webp-pixbuf-loader
%endif
Suggests: ffmpeg

%description
%{summary}.

%install
cd "%{yadigar_src}"
scripts/install.sh target/release/yadigar "%{buildroot}" /usr

%files
/usr/bin/yadigar
/usr/libexec/yadigar
/usr/lib/systemd/user/yadigar.service
/usr/share/applications/io.github.alper_han.yadigar.desktop
/usr/share/icons/hicolor/scalable/apps/io.github.alper_han.yadigar.svg
/usr/share/doc/yadigar
