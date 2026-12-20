# Maintainer: Parch Linux Team
pkgname=parch-driver-manager
pkgver=2.0.0
pkgrel=1
pkgdesc="Native Parch hardware driver manager"
arch=('x86_64')
url="https://github.com/Arvinkheradmand/Parch-Driver-Manager"
license=('GPL-3.0-only')
install=parch-driver-manager.install
depends=('gtk4' 'libadwaita' 'json-glib' 'glib2' 'polkit' 'pciutils' 'usbutils' 'curl' 'coreutils')
makedepends=('cmake' 'cargo' 'gcc' 'gettext' 'git')
_commit=41baf7f1f45f5e5ec3cd2258ddafa6d461e3c6ec
source=("${pkgname}::git+${url}.git#commit=${_commit}")
sha256sums=('SKIP')

build() {
  cd "${srcdir}/${pkgname}"
  cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/usr
  cmake --build build --parallel "$(nproc)"
}

check() {
  cd "${srcdir}/${pkgname}"
  cargo test --manifest-path backend/Cargo.toml --offline
}

package() {
  cd "${srcdir}/${pkgname}"
  DESTDIR="${pkgdir}" cmake --install build
}
