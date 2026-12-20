# Maintainer: Parch Linux Team
pkgname=parch-driver-manager
pkgver=2.0.0
pkgrel=3
pkgdesc="Native Parch hardware driver manager"
arch=('x86_64' 'aarch64')
url="https://github.com/Arvinkheradmand/Parch-Driver-Manager"
license=('GPL-3.0-only')
depends=('gtk4' 'libadwaita' 'json-glib' 'glib2' 'polkit' 'pciutils' 'usbutils')
makedepends=('cmake' 'cargo' 'gcc' 'gettext' 'pkgconf')
optdepends=('dkms: DKMS-based driver profiles' 'paru: AUR driver profiles (alternative to yay)' 'yay: AUR driver profiles (alternative to paru)' 'mkinitcpio: initramfs regeneration (alternative to dracut)' 'dracut: initramfs regeneration')
_source_commit='0179f21ddb2314e6850bb01deb81198e7278383c'
source=("${pkgname}-${pkgver}.tar.gz::https://codeload.github.com/Arvinkheradmand/Parch-Driver-Manager/tar.gz/${_source_commit}")
sha256sums=('SKIP')

build() {
  cd "${srcdir}/Parch-Driver-Manager-${_source_commit}"
  cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/usr
  cmake --build build --parallel "$(nproc)"
}

package() {
  cd "${srcdir}/Parch-Driver-Manager-${_source_commit}"
  DESTDIR="${pkgdir}" cmake --install build
}
