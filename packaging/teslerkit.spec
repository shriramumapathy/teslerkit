# Built by packaging/build-rpm.sh, which passes the version and the source folder.
%global debug_package %{nil}

Name:           teslerkit
Version:        %{tk_version}
Release:        1
Summary:        Clipboard history, screen recorder and file converter
License:        GPL-3.0-only
URL:            https://github.com/shriramumapathy/teslerkit

# The libraries it is linked to are found automatically. These are programs and plugins it runs.
Requires:       python3
Requires:       (gnome-shell >= 46 or kwin-wayland or kwin or sway or hyprland or xorg-x11-server-Xorg)
Requires:       pipewire-gstreamer
Requires:       gstreamer1-plugins-base
Requires:       gstreamer1-plugins-good
Requires:       gstreamer1-plugins-bad-free
Requires:       gstreamer1-plugin-libav
# Fedora leaves out x264. Either encoder works.
Requires:       (gstreamer1-plugin-openh264 or gstreamer1-plugins-ugly)
Requires:       /usr/bin/ffmpeg
Requires:       vips-tools >= 8.15
Recommends:     ghostscript
Recommends:     python3-gobject
Recommends:     python3-cairo
Suggests:       pandoc-cli
Suggests:       libreoffice-writer

%description
Searchable clipboard history in a floating panel, screen recording with a
camera bubble, and offline conversion of pictures, video, sound and documents.
A test version, not yet for everyday use.

%install
%{tk_source}/packaging/install-files.sh %{buildroot}
install -Dm644 %{tk_source}/LICENSE %{buildroot}%{_datadir}/licenses/%{name}/LICENSE

%files
%license %{_datadir}/licenses/%{name}/LICENSE
%{_bindir}/teslerkit-*
%{_userunitdir}/teslerkit-watcher.service
%{_datadir}/applications/dev.teslerkit.*.desktop
%{_datadir}/dbus-1/services/dev.teslerkit.*.service
%{_datadir}/glib-2.0/schemas/*teslerkit*.xml
%{_datadir}/gnome-shell/extensions/teslerkit@teslerkit.dev/
%{_datadir}/icons/hicolor/*/apps/dev.teslerkit.Panel*.svg

%changelog
* %{tk_date} TeslerKit developers <noreply@teslerkit.invalid> - %{tk_version}-1
- What changed: https://github.com/shriramumapathy/teslerkit/blob/main/packaging/changelog
