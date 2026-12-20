# Maintainer: Parch Linux Team
pkgname=parch-driver-manager
pkgver=2.0.0
pkgrel=1
pkgdesc="Native Parch hardware driver manager"
arch=('x86_64' 'aarch64')
url="https://github.com/Arvinkheradmand/Parch-Driver-Manager"
license=('GPL-3.0-only')
depends=('gtk4' 'libadwaita' 'json-glib' 'glib2' 'polkit' 'pciutils' 'usbutils')
makedepends=('cmake' 'cargo' 'gcc' 'gettext')
source=("${pkgname}-${pkgver}.tar.gz::${url}/archive/refs/heads/native-code-only.tar.gz")
sha256sums=('SKIP')

build() {
  cd "${srcdir}/Parch-Driver-Manager-native-code-only"
  cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/usr
  cmake --build build --parallel "$(nproc)"
}

package() {
  cd "${srcdir}/Parch-Driver-Manager-native-code-only"
  DESTDIR="${pkgdir}" cmake --install build
}
