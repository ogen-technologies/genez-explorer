# Licences et provenance

Copyright © 2026 genez-explorer contributors.

Le code original du navigateur, de l’inspecteur, des bibliothèques de l’espace Cargo principal et de l’adaptateur `genez-servo` est distribué sous la [GNU General Public License, version 3 uniquement](LICENSE) (`GPL-3.0-only`). Ce logiciel est fourni sans garantie, dans les limites prévues par la licence. Les fichiers et composants assortis de notices spécifiques conservent leurs propres licences.

The original genez-explorer code is licensed under the [GNU General Public License, version 3 only](LICENSE). The following components retain their own licenses.

## Composants et ressources

Le nom de l’application est `genez-explorer`. Le logo GENEZ est conservé dans les [ressources de marque](apps/genez-desktop/assets/brand/README.md).

| Composant | Origine et conditions |
| --- | --- |
| Servo, WebRender, Stylo et adaptateurs repris | Les [15 archives et leurs versions](engines/genez-servo/vendor/upstream.json) détaillent la licence de chaque composant. Voir la [MPL 2.0](engines/genez-servo/vendor/LICENSE-MPL-2.0), les notices propres à Surfman et les [modifications](engines/genez-servo/vendor/README.md). |
| PyQt6, Qt WebEngine et Qt Positioning | La [fenêtre multimédia](apps/genez-desktop/webengine/main.py) charge les paquets système Ubuntu. Les notices de Qt, de Chromium et de PyQt sont fournies par la distribution dans `/usr/share/doc/` avec les paquets correspondants. |
| Adaptateur Rust GStreamer | [genez-media-gstreamer](engines/genez-servo/media-backend/Cargo.toml) sous MPL 2.0. |
| Bibliothèque MSE GStreamer | [Sources, correctifs et recette](engines/genez-servo/media-backend/native-mse/README.md) sous [LGPL 2.1 ou ultérieure](engines/genez-servo/media-backend/native-mse/COPYING.LIB). La bibliothèque est chargée dynamiquement. |
| SpiderMonkey | [Archive Servo mozjs](https://github.com/servo/mozjs/releases/tag/mozjs-sys-v153.3.0-1), révision `153.3.0-1`. Les [sources de mozjs_sys](https://crates.io/crates/mozjs_sys/153.3.0-1) comprennent le moteur et ses notices. |
| eframe et zbus_xml | [Versions, empreintes et licences](vendor/upstream.json) et [correctifs](vendor/genez.patch). |
| Public Suffix List | [Liste intégrée](crates/genez-application/src/public_suffix_list.dat), publiée par [publicsuffix.org](https://publicsuffix.org/list/) sous [MPL 2.0](engines/genez-servo/vendor/LICENSE-MPL-2.0). |
| Gen Cypher 7 et lecteur de migration | [Provenance](gen-cypher/README.md) et [ISC](gen-cypher/LICENSE). |
| DM Sans, Manrope, Lucide | [Sources et inventaire](apps/genez-desktop/assets/README.md), licences [DM Sans](apps/genez-desktop/assets/design-system/fonts/dm-sans-LICENSE), [Manrope](apps/genez-desktop/assets/design-system/fonts/manrope-LICENSE) et [Lucide](apps/genez-desktop/assets/design-system/icons/LICENSE). |

Les fichiers [Cargo.lock](Cargo.lock), [Servo](engines/genez-servo/Cargo.lock) et [Gen Cypher](gen-cypher/Cargo.lock) fixent les autres dépendances. L’inventaire CycloneDX du paquet regroupe ces trois résolutions, y compris les dépendances facultatives, de test et de construction. Il inclut aussi les empreintes des trois programmes, des quatre modules Python du bureau et de la bibliothèque MSE. Les pilotes, les codecs et les autres bibliothèques du système proviennent de la distribution.

Avant de diffuser des binaires, vérifier les notices des dépendances effectivement embarquées, les droits sur la marque et les ressources, puis fournir les sources correspondantes avec les instructions de reconstruction. Voir la [procédure de publication](docs/release.md).

## Notices MIT des sources intégrées

Les trois projets ci-dessous publient les mêmes conditions MIT. Les liens renvoient aux révisions exactes utilisées pour les correctifs du navigateur.

- [eframe](https://github.com/emilk/egui/blob/1669e52a7ccfc3489c1b0999b9ed48894a0b3887/LICENSE-MIT) — Copyright (c) 2018-2021 Emil Ernerfeldt <emil.ernerfeldt@gmail.com>
- [sea-query-rusqlite](https://github.com/SeaQL/sea-query/blob/f4f75ea470ce25572f3d3c856d6ebf1b10d6f62f/LICENSE-MIT) — Copyright (c) 2020 Tsang Hao Fung
- [zbus_xml](https://github.com/dbus2/zbus/blob/25876f399b068749c337374505c35e92dc9e5872/LICENSE-MIT) — Zeeshan Ali Khan et les contributeurs du projet zbus

```text
Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```
