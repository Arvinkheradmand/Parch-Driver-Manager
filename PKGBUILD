# Maintainer: Parch Linux Team
pkgname=parch-driver-manager
pkgver=2.0.0
pkgrel=1
pkgdesc="Native Parch hardware driver manager"
arch=('x86_64' 'aarch64')
url="https://github.com/Arvinkheradmand/Parch-Driver-Manager"
license=('GPL-3.0-only')
depends=('gtk4' 'libadwaita' 'json-glib' 'glib2' 'polkit' 'pciutils' 'usbutils' 'curl')
optdepends=('rfkill: detect Bluetooth and wireless radio block state')
makedepends=('cmake' 'cargo' 'gcc' 'gettext')
source=("${pkgname}-${pkgver}.tar.gz::${url}/archive/refs/tags/v${pkgver}.tar.gz")
sha256sums=('SKIP')

build() {
  cd "${srcdir}/Parch-Driver-Manager-${pkgver}"
  cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/usr
  cmake --build build --parallel "$(nproc)"
}

check() {
  cd "${srcdir}/Parch-Driver-Manager-${pkgver}"
  cargo test --manifest-path backend/Cargo.toml --offline --all-targets
}

package() {
  cd "${srcdir}/Parch-Driver-Manager-${pkgver}"
  DESTDIR="${pkgdir}" cmake --install build
}
