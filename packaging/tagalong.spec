# Used by packaging/build, which has built the program and says what goes in.
%global debug_package %{nil}
%global _build_id_links none
%global __os_install_post %{nil}
Name:           tagalong
Version:        %{version}
Release:        %{release}
Summary:        Follows repositories and installs their signed packages
License:        MIT
URL:            https://github.com/shanefagan/tagalong
AutoReqProv:    no
Requires:       /usr/bin/rpm2archive
Requires:       tar
Requires:       ca-certificates
Recommends:     /usr/bin/notify-send
Recommends:     /usr/bin/secret-tool

%description
You choose the repositories. It checks who made their packages before it hands
them to dnf or zypper, says what they bring that runs as root, and looks for
updates.

%install
mkdir -p %{buildroot}
cp -r %{tree}/. %{buildroot}/

%files
/usr/bin/tagalong
/usr/lib/systemd/user/tagalong.service
/usr/lib/systemd/user/tagalong.timer
/usr/share/fish/vendor_completions.d/tagalong.fish
/usr/share/bash-completion/completions/tagalong
/usr/share/zsh/site-functions/_tagalong
/usr/share/man/man1/tagalong.1.gz
%doc /usr/share/doc/tagalong
%license /usr/share/licenses/tagalong
