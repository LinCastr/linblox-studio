# Packs the program that was already built. Run it through scripts/build-package.sh.
%global debug_package %{nil}
%global __strip /bin/true

Name:           linblox-studio
Version:        %{linblox_version}
Release:        1
Summary:        Roblox Studio on Linux through Wine (unofficial)
License:        MIT
URL:            https://github.com/LinCastr/linblox-studio
ExclusiveArch:  x86_64
Requires:       hicolor-icon-theme
Requires:       libX11
Requires:       libXcursor
Requires:       libXi
Requires:       libxkbcommon
Requires:       libwayland-client
Requires:       vulkan-loader
Requires:       xdg-utils

%description
Installs Roblox Studio, keeps it up to date and runs it through Wine. It can
also connect Studio to AI assistants and to code files on your disk.

Unofficial community project, not affiliated with, endorsed by, or sponsored by
Roblox Corporation.

%install
%{linblox_root}/scripts/stage-package.sh %{linblox_program} %{buildroot}

%files
%license /usr/share/licenses/linblox-studio/LICENSE
%{_bindir}/linblox-studio
%{_datadir}/applications/linblox-studio.desktop
%{_datadir}/icons/hicolor/scalable/apps/linblox-studio.svg
%{_datadir}/icons/hicolor/256x256/apps/linblox-studio.png
%{_datadir}/mime/packages/linblox-studio.xml
%{_datadir}/metainfo/io.github.lincastr.LinbloxStudio.metainfo.xml
