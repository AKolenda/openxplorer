#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-only
# Builds the package of one format, verifies it and leaves it in dist/native/
# for .github/workflows/native-distros.yml (the preview) and checks.yml (the
# stable release) to publish. Run it as the unprivileged user from the
# repository root.
# Usage: build-package.sh deb|rpm|arch|appimage [io.winspace.Development.Native|io.winspace.Development]
set -eu

format=${1:?usage: build-package.sh deb|rpm|arch|appimage [application ID]}
app_id=${2:-io.winspace.Development.Native}
case "$app_id" in
    io.winspace.Development.Native) package_name=openxplorer-native ;;
    io.winspace.Development) package_name=openxplorer ;;
    *)
        echo "Unknown application ID: $app_id" >&2
        exit 2
        ;;
esac
output=dist/native
version=$(python3 - <<'EOF'
import tomllib
with open('native/Cargo.toml', 'rb') as manifest:
    print(tomllib.load(manifest)['workspace']['package']['version'])
EOF
)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$output" "$work/tree"

# Checks the files of the package unpacked into $work/tree.
verify_tree() {
    python3 native/tools/verify_layout.py --app-id "$app_id" --layout fhs \
        --version "$version" "$work/tree"
}

case "$format" in
    deb)
        export PATH="$HOME/.cargo/bin:$PATH"
        package=$(python3 native/tools/build_deb.py --app-id "$app_id" --output-directory "$output")
        python3 native/tools/verify_deb.py "$package"
        ;;
    appimage)
        # build_appimage.py verifies the AppDir before packing it and
        # starts the packed image.
        export PATH="$HOME/.cargo/bin:$PATH"
        python3 native/tools/build_appimage.py --app-id "$app_id" --output-directory "$output"
        ;;
    rpm)
        # The distribution's own Rust builds the RPM, as its build service
        # would; rustup's only downloads the vendored crates.
        PATH="$HOME/.cargo/bin:$PATH" python3 native/tools/source_archive.py --vendor \
            --output-directory "$HOME/rpmbuild/SOURCES"
        # Fedora tags the release with its version (.fc44); openSUSE sets no
        # tag, so its RPM gets the distribution's ID (.opensuse_tumbleweed)
        # and the release's two RPMs have names that tell them apart.
        dist=$(rpm --eval '%{?dist}')
        if [ -z "$dist" ]; then
            dist=.$(. /etc/os-release && printf '%s' "$ID" | tr -c 'a-z0-9' '_')
        fi
        rpmbuild -bb --define "app_id $app_id" --define "dist $dist" \
            native/packaging/rpm/openxplorer.spec
        package=$(find "$HOME/rpmbuild/RPMS" -name "$package_name-[0-9]*.rpm" | head -n 1)
        cp "$package" "$output/"
        rpm2cpio "$package" | (cd "$work/tree" && cpio -idm --quiet)
        verify_tree
        ;;
    arch)
        python3 native/tools/source_archive.py --output-directory "$work"
        cp native/packaging/arch/PKGBUILD "$work/"
        (cd "$work" && _app_id=$app_id makepkg --noconfirm)
        package=$(find "$work" -maxdepth 1 -name "$package_name-[0-9]*.pkg.tar.zst" | head -n 1)
        cp "$package" "$output/"
        tar --zstd -x -f "$package" -C "$work/tree"
        verify_tree
        ;;
    *)
        echo "Unknown package format: $format" >&2
        exit 2
        ;;
esac
