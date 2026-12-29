# Performance de navigation et de présentation

## Réponse de la molette · 25 décembre 2026

Le [compositeur](../engines/genez-servo/vendor/servo-paint/webview_renderer.rs) applique au moins 50 % du déplacement dès le premier affichage après acceptation de l’événement DOM. Seuls les 48 derniers pixels au maximum sont interpolés pendant 50 ms. Les crans dans le même sens terminent d’abord le déplacement déjà accepté sur le même élément. Une inversion abandonne le reliquat. Les gestes précis du pavé tactile, les deltas fractionnaires, les animations réduites et le mode performance conservent le trajet direct.

Le [test de défilement](../engines/genez-servo/tests/wheel_motion_smoke.py) relève la première ligne des images présentées à 60 Hz en 640 × 480 avec llvmpipe. Les trois essais de 96 px, deux vers le bas et un vers le haut, donnent les résultats suivants.

| Mesure | Avant | Après |
|---|---:|---:|
| Mouvement sur la première image | 24 px | 48 px |
| Durée programmée de l’interpolation | 95 ms | 50 ms |
| Images avec mouvement | 6 à 7 | 4 |
| Positions observées au premier cran | 24, 50, 68, 82, 91, 96 | 48, 78, 92, 96 |
| Distance totale par cran | 96 px | 96 px |

Pour une impulsion de 192 px, la première image atteint 144 px. Le test vérifie également deux crans rapprochés suivis d’une inversion, l’annulation par la page et un conteneur imbriqué. Ces résultats décrivent les images du moteur sur la machine de test. La fréquence de l’écran et les délais de présentation influencent le nombre d’images visibles.

## Fidélité du rendu sur Aloa Milla · 25 décembre 2026

La comparaison de la [page d’accueil](https://aloamilla.fr/) dans Brave et Genez a mis en évidence trois défauts qui se cumulaient. Les règles de thème dépendaient de `:has()`. Une image de masque absente transformait la fleur du logo en carré et une bordure animée recouvrait le texte du bouton. Enfin, les sauts de ligne et les proportions des photos déplaçaient tout le contenu qui suivait. Les [correctifs du moteur](../engines/genez-servo/vendor/README.md) s’appliquent aux propriétés CSS concernées, sans condition sur le domaine.

### Géométrie mesurée en pixels CSS

| Mesure | Brave | Genez avant | Genez corrigé |
|---|---:|---:|---:|
| Hauteur du titre à 1 440 px | 207,3 | 311,1 | 207,4 |
| Hauteur de la première photo de produit à 1 440 px | 512 | 682,7 | 512 |
| Début de la section suivante à 1 440 px | 2 116,8 | 2 279,3 | 2 116,2 |
| Hauteur de la première photo à 390 px | 456 | 608 | 456 |
| Largeur défilable du document à 390 px | 390 | 412 | 390 |
| Hauteur du document à 390 px | 10 434 | 10 854 | 10 433 |

Le débordement à 390 px provenait de trois calculs distincts. La largeur minimale d’un libellé flexible agrandissait la grille du pied de page. La marge intérieure d’une carte était comptée deux fois pour un badge en position absolue. L’inclinaison d’un texte s’appliquait aussi à son décalage vertical dans sa carte. Le [test local de composition](../engines/genez-servo/tests/css_composition_smoke.py) vérifie que le défilement reste disponible lorsqu’un enfant dépasse effectivement de sa boîte.

### Écart visuel avec Brave

Les valeurs sont les moyennes des différences absolues des canaux rouge, vert et bleu, entre 0 et 255. Zéro indique une correspondance exacte. Chaque capture du contenu a été comparée à celle de Brave, sans recadrage, redimensionnement ni recalage.

| Fenêtre de contenu | Vues | Avant | Après |
|---|---:|---:|---:|
| 1 440 × 900 | 7 | 22,75 | 2,84 |
| 390 × 844 | 1 | 16,37 | 5,35 |
| 1 024 × 768 | 1 | 16,00 | 4,20 |
| 1 920 × 1 080 | 1 | 11,55 | 2,59 |

Le protocole utilise des profils temporaires, un pixel physique par pixel CSS, Brave sans interface et Genez en profil Standard avec llvmpipe. Les deux versions de Genez sont compilées avec le profil Cargo `browser`. La largeur de 390 px est obtenue par redimensionnement sur ordinateur. Après chargement des polices et des images visibles, les positions verticales à 1 440 px sont 0, 650, 1 120, 1 930, 2 720, 3 550 et 4 280 px, avec environ une seconde de stabilisation après chaque défilement. Les trois autres largeurs ont été relevées en haut de page. Les dimensions viennent de `getBoundingClientRect()`, `scrollWidth` et `scrollHeight`.

Une seconde vérification avec `genez-inspect --servo` et les exécutables de production donne un écart de 12,82 avant et 2,57 après, en haut de page à 1 440 × 900. Le test local de composition passe sur llvmpipe et sur le pilote matériel Mesa Intel UHD Graphics.

Les animations restent actives. Les polices, les effets de transparence et les changements du site peuvent faire varier ces chiffres. À 1 440 px, des retours à la ligne dans les abonnements allongent le document de 23 px dans Genez. À 1 024 px, les deux navigateurs présentent un débordement horizontal, avec une largeur défilable de 1 074 px dans Brave et 1 072 px dans Genez. Les mesures portent sur la fidélité visuelle. Elles ne mesurent ni la cadence d’affichage ni la latence.

## Réactivité des entrées et conversion parallèle · 25 décembre 2026

### Du bouton au document

Dans [Servo](../engines/genez-servo/vendor/servo-script/event_loop/script_thread.rs), les touches, boutons de souris et événements de méthode de saisie sont livrés au document actif dans leur tâche native. Les mouvements et les événements de molette déjà en file gardent leur ordre. Les mouvements successifs restent regroupés. Si un relâchement du bouton ou une saisie modifie le document, Servo peut préparer son affichage après les microtâches, en conservant la cadence normale des animations.

Cette passe est limitée à une toutes les 8 ms par thread de script. Elle concerne uniquement le document ciblé et laisse la priorité à toute mise à jour normale déjà prête. La fermeture, la suspension, le blocage de la mise en page, une attente de redimensionnement ou de mise à jour de canvas empêchent ce traitement anticipé. Les contrôles de visibilité, les limites de capture et la synchronisation des textures restent inchangés.

Le [test des entrées](../engines/genez-servo/tests/input_dispatch_bench.py) envoie deux commandes natives par action puis mesure le temps jusqu’à la réception du message du gestionnaire DOM `click` ou `keyup`. La mesure inclut le transport local et la console. L’ordre des événements est vérifié, ainsi que l’effet dans les pixels d’une microtâche déclenchée par un dernier clic. Deux séries de 64 actions par type et par version suivent quatre actions de chauffe. La page est locale et le moteur utilise llvmpipe.

| Action | Délai médian avant → après | 95ᵉ percentile avant → après |
|---|---:|---:|
| Clic | 11,27 → 0,37 ms | 18,97 → 0,66 ms |
| Appui et relâchement d’une touche | 19,86 → 0,09 ms | 20,05 → 0,28 ms |

### Du clic à la texture

Le [test de la chaîne de rendu](../apps/genez-desktop/src/render_pipeline_bench.rs) vérifie que le pixel du compteur de clics est correctement modifié dans la texture egui, pendant une animation mêlant CSS et canvas. La cadence demandée est de 60 Hz. Chaque passage envoie 100 clics dans chacune des deux tailles de fenêtre. La comparaison alterne les binaires dans l’ordre avant, après, après, avant. Les moyennes des deux médianes et des deux 95ᵉ percentiles décrivent les 800 clics validés. Ce délai s’arrête avant l’envoi à la carte graphique et la présentation physique.

| Fenêtre | Médiane avant → après | 95ᵉ percentile avant → après |
|---|---:|---:|
| 960 × 640 | 33,70 → 17,42 ms | 34,08 → 17,93 ms |
| 1 920 × 1 080 | 33,85 → 17,42 ms | 35,99 → 18,17 ms |

### Chemin logiciel

Le [calcul des zones modifiées](../apps/genez-desktop/src/frame_upload/damage.rs) compare l’image à la texture réellement présentée si les indications de changement sont absentes ou périmées. Il garde les limites exactes des bandes de 64 lignes et élimine les bandes intactes avant d’identifier les colonnes à mettre à jour. Le plafond de 16 rectangles et le retour à une zone englobante en cas de fragmentation restent en vigueur.

La [conversion des pixels](../apps/genez-desktop/src/frame_upload/conversion.rs) répartit les images d’au moins 524 288 pixels entre le fil de préparation et au plus trois auxiliaires Rayon. Chaque tâche remplit une tranche exclusive de la même allocation. Les petites corrections restent séquentielles. Le nombre de tâches est plafonné à la moitié des processeurs logiques, dans une plage de un à quatre. La variable `GENEZ_CPU_LANES` permet de réduire cette limite au démarrage. En cas d’indisponibilité du groupe de threads, le fil appelant effectue l’ensemble du travail. Le cache des images reste limité à 32 Mio.


Les mesures suivantes portent sur le chemin logiciel sans indication de changement, avec le profil optimisé `browser` sur 16 processeurs logiques, dont quatre au plus participent à ce calcul. Pour chaque cas de la branche `adaptive` de `frame_upload_microbenchmark`, six images de chauffe précèdent 32 mesures. L’ordre des quatre exécutions et la méthode de calcul des percentiles sont les mêmes que pour les clics.

| Image | Médiane avant → après | 95ᵉ percentile avant → après |
|---|---:|---:|
| 1080p inchangée | 0,315 → 0,105 ms | 0,342 → 0,135 ms |
| 1080p avec curseur | 0,323 → 0,095 ms | 0,348 → 0,139 ms |
| 1080p avec deux coins modifiés | 0,627 → 0,100 ms | 0,671 → 0,116 ms |
| 1080p opaque complète | 0,535 → 0,194 ms | 0,613 → 0,252 ms |
| 1080p à transparence variable | 2,553 → 0,750 ms | 2,772 → 0,933 ms |
| 4K inchangée | 2,712 → 1,244 ms | 2,850 → 1,379 ms |
| 4K avec curseur | 2,607 → 1,219 ms | 2,834 → 1,420 ms |
| 4K avec deux coins modifiés | 4,988 → 1,239 ms | 5,513 → 1,410 ms |
| 4K opaque complète | 3,003 → 1,628 ms | 3,209 → 1,962 ms |
| 4K à transparence variable | 10,445 → 2,991 ms | 11,176 → 3,643 ms |

Une exécution entière de ce microbenchmark passe en moyenne de 4,83 à 3,30 s. Le temps CPU cumulé en mode utilisateur et noyau monte de 4,82 à 5,75 s (+19,3 %). Le pic de mémoire résidente reste proche de 118 Mio. Ces totaux comprennent la création des images et le chemin de référence. Ils ne mesurent ni la consommation en navigation courante ni l’autonomie.

La préparation des petites tuiles opaques utilise une vérification spécialisée pour les lignes de 64 pixels. Sur le défilement 1080p avec un bandeau et une colonne, la médiane des quatre médianes de `tiled_preparation_benchmark` passe de 74,5 à 72,4 µs et celle des 95ᵉ percentiles de 91,4 à 83,8 µs. Les deux coins modifiés après une image sautée restent proches de 5,5 µs.

### Reproduire les mesures de réactivité

Depuis la racine d’un dépôt avec les dépendances locales déjà préparées, utiliser une session de terminal dédiée au rendu logiciel. Pour mesurer le coût CPU, lancer le binaire de test indiqué par Cargo avec `/usr/bin/time -f "%e %U %S %M"` et le filtre `frame_upload_microbenchmark --ignored --nocapture --test-threads=1` afin d’exclure la compilation.

```sh
sh engines/genez-servo/dev-local.sh build --profile browser --bin genez-servo
export GENEZ_SERVO_EXECUTABLE="$PWD/.tooling/servo-target/browser/genez-servo"
export LD_LIBRARY_PATH="$PWD/.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu"
export GENEZ_SERVO_LIBRARY_PATH="$LD_LIBRARY_PATH" GENEZ_SERVO_RENDERER=software GENEZ_AUDIO_SINK=fakesink
python3 -B engines/genez-servo/tests/input_dispatch_bench.py "$GENEZ_SERVO_EXECUTABLE" --samples 64
GENEZ_REFRESH_RATE_HZ=60 GENEZ_PIPELINE_BENCH_SECONDS=3 GENEZ_PIPELINE_BENCH_CLICKS=100 \
  sh scripts/dev-local.sh test --profile browser --locked --offline --workspace --lib --bins \
  render_pipeline_benchmark -- --ignored --nocapture --test-threads=1
sh scripts/dev-local.sh test --profile browser --locked --offline --workspace --lib --bins \
  frame_upload_microbenchmark -- --ignored --nocapture --test-threads=1
sh scripts/dev-local.sh test --profile browser --locked --offline --workspace --lib --bins \
  tiled_preparation_benchmark -- --ignored --nocapture --test-threads=1
```

### Contrôle de la présentation sur le GPU

Le [test de parallaxe](../scripts/benchmark_parallax.py) compare les paquets Ubuntu extraits avant et après cette série de changements sur Wayland, avec une GeForce RTX 3050 Ti, un écran de 3 440 × 1 440 à 144 Hz et une zone web de 3 384 × 1 378. Les quatre passages suivent le même ordre que le test des clics. Chaque phase dure quatre secondes par passage.

| Phase | Images présentées/s avant → après | Rafraîchissements manqués estimés avant → après | Entrée à l’échange des tampons au 95ᵉ percentile avant → après |
|---|---:|---:|---:|
| Repos de la scène animée | 143,14 → 144,03 | 7 → 0 | — |
| Mouvement | 139,40 → 142,38 | 37 → 13 | 10,10 → 7,48 ms |
| Zoom | 142,39 → 142,27 | 13 → 14 | — |
| Mouvement et zoom | 140,02 → 143,15 | 32 → 7 | 9,79 → 8,06 ms |

Les cadences et percentiles sont les moyennes des deux passages par version. Les rafraîchissements manqués sont cumulés. Le mouvement de référence varie de 136,55 à 142,25 images/s entre les deux essais. Le zoom seul ne montre pas de gain reproductible. En mouvement, la peinture peut encore prendre 21,78 ms sur une image, au-delà des 6,94 ms disponibles à 144 Hz. Ces essais de présentation GPU n’isolent pas le coût de la conversion logicielle.

Le confinement et la présentation externe sont restés actifs pendant les quatre passages, sans relecture GPU pendant les mesures. Un essai séparé en plein écran a vérifié trois points de référence sur fond coloré, avec des opacités nulle, intermédiaire et pleine.

Pour reproduire les contrôles matériels, utiliser une nouvelle session de terminal sans forcer le rendu logiciel et le binaire de production préparé par `sh scripts/build-browser.sh`.

```sh
python3 -B scripts/benchmark_parallax.py genez --binary ./target/debug/genez --seconds 4 --chrome
python3 -B scripts/benchmark_parallax.py genez --binary ./target/debug/genez --seconds 2 --check-pixels
```

## Défilement entre deux colonnes et transferts GPU · 25 décembre 2026

### Pages à deux colonnes fixes

Le [banc de défilement](../engines/genez-servo/tests/scroll_patches_bench.py) utilise un bandeau de 48 px, une colonne gauche de 72 px, une colonne droite de 96 px et des pas de 32 px dans les deux sens. Avant cette modification, les deux bords modifiés entraînaient la copie de toute l’image. Avec le [découpage adaptatif](../engines/genez-servo/src/frame_transport.rs), cinq rectangles suffisent sur cette scène. Si la séparation produit trop de rectangles, le moteur reprend la comparaison sur toute la largeur. La limite reste de 16 rectangles par trame.

| Fenêtre | Octets RGBA avant → après | Baisse du volume | Livraison médiane avant → après | 95ᵉ percentile avant → après |
|---|---:|---:|---:|---:|
| 1 280 × 720 | 3 686 400 → 910 848 | 75,3 % | 7,23 → 6,49 ms | 7,89 → 7,12 ms |
| 1 920 × 1 080 | 8 294 400 → 1 398 528 | 83,1 % | 13,98 → 12,04 ms | 15,05 → 12,79 ms |

Le moteur de référence prenait déjà en charge les corrections après translation. Les deux binaires de développement ont été exécutés dans l’ordre avant, après, après, avant avec llvmpipe. Chaque passage comprend 4 images de chauffe et 32 mesures par définition. Les 288 images ont été vérifiées octet par octet par rapport à des captures RGBA brutes aux mêmes positions. Sur les témoins sans colonne ou avec une seule colonne, le volume transféré reste identique entre versions.

Le délai court de la demande de capture à la réception du dernier octet, avant reconstruction en Python. En 1080p, la comparaison supplémentaire porte l’encodage médian de 0,16 à 0,92 ms et le délai de livraison baisse de 13,9 %. La médiane avec reconstruction Python passe de 13,99 à 13,53 ms. Le temps de stabilisation de la molette et la présentation physique sont exclus. Ces chiffres concernent le chemin logiciel entre processus.

Pour reproduire ces essais, reprendre les variables d’environnement de la [section de reproduction](#reproduire-les-mesures) et exécuter chaque commande deux fois, dans l’ordre indiqué ci-dessus. `SERVO_AVANT` désigne le chemin du binaire de développement de référence.

```sh
python3 -B engines/genez-servo/tests/scroll_patches_bench.py "$SERVO_AVANT" --both --samples 32
python3 -B engines/genez-servo/tests/scroll_patches_bench.py "$GENEZ_SERVO_EXECUTABLE" --both --require-split --samples 32
```

### Préparation côté interface et pilote

Le [convertisseur de textures](../apps/genez-desktop/src/frame_upload.rs) peut réutiliser toutes les images du lot précédent, dans la limite de 16 images et de 32 Mio de capacité cumulée. Il choisit le plus petit tampon disponible de taille adaptée. Rust impose l’accès exclusif avant chaque écriture. Une image encore détenue par l’interface reste intacte.

La conversion vérifie les canaux alpha de 16 pixels à la fois et traite au plus 16 Kio avant de recopier les plages opaques. Les blocs contenant de la transparence passent par la conversion native d’egui. Le test compare les 65 536 couples possibles entre une valeur de canal et l’alpha à `ColorImage::from_rgba_unmultiplied`.

| Préparation CPU | Médiane avant → après | 95ᵉ percentile avant → après |
|---|---:|---:|
| Défilement avec un bandeau et une colonne en 1080p | 98,6 → 74,9 µs | 167,0 → 89,8 µs |
| Deux coins modifiés après une image sautée en 1080p | 7,43 → 5,94 µs | 8,92 → 7,95 µs |

Le test `tiled_preparation_benchmark` mesure les mêmes tuiles dans les deux versions. Les valeurs sont les médianes de quatre passages par version, avec 8 itérations de chauffe et 64 mesures à chaque passage. Le transfert physique vers le GPU est exclu.

| Images complètes, préparation CPU | Avant | Après |
|---|---:|---:|
| 1 920 × 1 080, opaque | 0,764 ms | 0,525 ms |
| 3 840 × 2 160, opaque | 4,354 ms | 2,988 ms |
| 1 920 × 1 080, alpha variable | 2,529 ms | 2,620 ms |
| 3 840 × 2 160, alpha variable | 10,177 ms | 10,310 ms |

Le test `frame_upload_microbenchmark` alterne les deux sens de conversion. Les chiffres ci-dessus donnent la moyenne des deux médianes de la branche `adaptive` par version, sur deux passages de 32 mesures après 6 itérations de chauffe. L’ordre est avant, après, après, avant. Le gain atteint environ 31 % pour les images opaques. Le cas synthétique alternant les alphas 0, 1, 127, 254 et 255 reste légèrement plus lent de 0,09 à 0,13 ms. Le cas de l’image inchangée n’indique pas de gain systématique.

```sh
sh scripts/dev-local.sh test --profile browser --offline --locked --workspace --lib --bins \
  frame_upload_microbenchmark -- --ignored --nocapture --test-threads=1
```

WebRender prépare ses six tables dans une session de transfert commune. Une table entière ou flottante tenant sur une ligne transfère les seuls blocs utilisés et conserve la largeur physique attendue par les shaders. Une table active comptant une à trois lignes conserve son allocation minimale de huit lignes. [Les tests de la politique mémoire](../crates/genez-gpu/tests/frame_data.rs) simulent 1 440 images consécutives et contrôlent aussi la libération des textures inutilisées. Dans le [chemin de copie OpenGL](../crates/genez-gpu/src/native.rs), seules la cible de dessin et l’activation du découpage sont sauvegardées puis restaurées. Le dessin normal conserve sa sauvegarde complète sans allocation de vecteur.

### Présentation matérielle sur Wayland

Le [test de parallaxe](../scripts/benchmark_parallax.py) a exécuté les deux paquets Ubuntu extraits dans l’ordre avant, après, après, avant. Chaque phase dure quatre secondes par passage. Sur une dalle 3 440 × 1 440 à 144 Hz et une RTX 3050 Ti, la zone web mesure 3 384 × 1 378 avec l’interface du navigateur. Les cadences et percentiles sont les moyennes des deux relevés par version. Les rafraîchissements manqués sont les totaux estimés sur les deux passages. La durée de peinture provient de la trace `Paint` du moteur.

| Phase | Images présentées/s avant → après | Rafraîchissements manqués avant → après | Peinture au 95ᵉ percentile avant → après | Peinture au 99ᵉ percentile avant → après |
|---|---:|---:|---:|---:|
| Repos | 144,00 → 143,77 | 0 → 2 | 516 → 552 µs | 644 → 670 µs |
| Mouvement | 142,50 → 142,90 | 12 → 9 | 634 → 565 µs | 702 → 683 µs |
| Zoom | 141,92 → 141,40 | 17 → 21 | 869 → 791 µs | 5 412 → 2 800 µs |
| Mouvement et zoom | 142,73 → 143,50 | 10 → 4 | 731 → 600 µs | 5 505 → 1 365 µs |

En phase combinée, le délai entre entrée et échange des tampons au 95ᵉ percentile passe de 7,42 à 7,31 ms. Les pointes existent encore. La pire peinture combinée atteint 9,94 ms contre 6,03 ms auparavant et un pic de mouvement atteint 20,01 ms. La cadence en zoom seul baisse légèrement malgré une peinture plus courte. Ces essais locaux ne démontrent ni 144 Hz constants ni un classement face aux autres navigateurs.

Les quatre essais confirment la présentation externe et le confinement actif, sans relecture des pixels pendant les mesures. Un essai distinct, sans interface et avec copie GPU, valide les points de contrôle de l’image en 3 440 × 1 440. Le [test de bout en bout](../apps/genez-desktop/src/render_pipeline_bench.rs) en rendu logiciel à 60 Hz a confirmé les 200 clics sur deux tailles de fenêtre. La médiane du clic à la mise à jour de la texture est de 33,73 ms en 1080p.

Pour reproduire les phases sur la session graphique courante, fermer le navigateur puis lancer les commandes suivantes depuis la racine du dépôt après la compilation de production.

```sh
python3 -B scripts/benchmark_parallax.py genez --binary ./target/debug/genez --seconds 4 --chrome
GENEZ_DIRECT_GPU=0 GENEZ_GPU_DAMAGE=1 python3 -B scripts/benchmark_parallax.py genez \
  --binary ./target/debug/genez --seconds 2 --check-pixels
```

## Défilement avec éléments fixes · 24 décembre 2026

Le [banc de défilement](../engines/genez-servo/tests/scroll_patches_bench.py) envoie des mouvements de 32 pixels dans les deux sens à Servo. Un en-tête fixe de 48 pixels et une barre latérale de 72 pixels empêchaient la réutilisation de la zone déplacée. Le moteur peut désormais envoyer la bande découverte et les corrections en un message. Avec cette page, les trois rectangles couvrent entre 12 et 19 % de la surface. Le cas témoin sans éléments fixes conserve son transfert d’une seule bande.

| Fenêtre et scène | Octets RGBA avant | Octets RGBA après | Médiane avant → après | 95ᵉ percentile avant → après |
|---|---:|---:|---:|---:|
| 1 280 × 720, témoin | 163 840 | 163 840 | 5,97 → 5,95 ms | 6,61 → 6,53 ms |
| 1 280 × 720, éléments fixes | 3 686 400 | 671 232 | 7,27 → 6,26 ms | 7,82 → 6,89 ms |
| 1 920 × 1 080, témoin | 245 760 | 245 760 | 11,13 → 11,17 ms | 11,74 → 12,06 ms |
| 1 920 × 1 080, éléments fixes | 8 294 400 | 1 020 672 | 13,94 → 11,52 ms | 14,69 → 12,61 ms |

Les deux binaires optimisés ont tourné en ordre avant, après, après, avant avec llvmpipe LLVM 22.1.2, peinture conservée et scène dynamique actives. Chaque passage comprend 4 images de chauffe et 32 mesures par scène, soit 64 mesures par version et par ligne. Les 576 images reconstruites, chauffe comprise, concordent octet par octet avec les positions de référence prises au préalable en RGBA brut. Les durées de la colonne `delivery_ms` vont de la demande de capture à la réception du dernier octet par le lecteur Python. Elles excluent le délai de défilement avant la demande, la reconstruction, le transfert vers le GPU et la présentation physique.

En 1080p avec éléments fixes, l’encodage médian coûte 0,67 ms au lieu de 0,14 ms. La baisse de 87,7 % du volume transmis compense ce coût et réduit de 17,4 % le délai médian de réception. La peinture prend encore environ 8,5 ms. Les résultats du témoin restent proches, avec un 95ᵉ percentile légèrement plus élevé en 1080p. Ces mesures concernent les scènes locales sur ce pilote.

### Préparation des textures du bureau

Le [test Rust de préparation](../apps/genez-desktop/src/frame_upload.rs) alterne les deux modes sur les mêmes pixels en 1 920 × 1 080. Il effectue 8 passages de chauffe et 64 mesures par mode. Ces durées isolent la conversion CPU vers les textures egui. Elles excluent la création des tuiles, les pilotes et l’écran.

| Scène | Préparation avant → après, médiane | 95ᵉ percentile avant → après | Octets préparés avant → après |
|---|---:|---:|---:|
| Défilement de 32 px avec bandeau et barre latérale | 723 → 92 µs | 741 → 150 µs | 7 802 880 → 1 020 672 |
| Deux coins modifiés et une image intermédiaire sautée | 563 → 7 µs | 593 → 9 µs | 8 294 400 → 94 208 |

Le premier cas compare une image linéaire et sa version tuilée corrigée. Le second compare la reconversion intégrale à la détection des tuiles partagées avec la texture présentée. Une autre scène animée du [test d’intégration](../apps/genez-desktop/src/render_pipeline_bench.rs) a confirmé les 200 clics dans les textures, à 960 × 640 puis à 1 920 × 1 080. Sur cette exécution, le délai médian du clic à la texture était de 33,8 ms en 1080p avec une cadence demandée de 60 Hz.

### Onglets masqués et récupération de mémoire

La [politique de veille](implementation/browser-runtime.md#mémoire-et-supervision)
libère des caches reconstruisibles. Un onglet conserve le même processus, son
document, ses connexions, son historique et l’état JavaScript. Le navigateur
ne crée aucun instantané de la page sur disque. Le retour au premier plan peut
réallouer des textures. La consommation après reprise peut donc dépasser celle
mesurée avant le masquage.

Le [test de reprise](../engines/genez-servo/tests/background_memory_smoke.py)
utilise une page locale de 1 600 × 960 pixels avec un formulaire, des ombres,
des dégradés, des flous, un défilement et un minuteur. Il demande directement
la purge au moteur de développement après le masquage pour répéter les cycles
sans attendre cinq minutes. Le témoin exécute la même page sans demande de
purge. La comparaison de la reprise tolère un écart d’une unité par canal sur
les dégradés. Les deux exécutables sont construits avec le profil `browser`.

```sh
python3 -B engines/genez-servo/tests/background_memory_smoke.py "$MOTEUR" --baseline "$TEMOIN" --cycles 5
```

Sous Linux avec le rendu logiciel, les cinq cycles sur le même processus ont
donné les résultats suivants en Mio de RSS. La sonde lit `smaps_rollup` au
repos, puis 1,3 seconde après la demande. Les écarts dépendent du contenu, de
l’allocateur et du pilote. Ils ne constituent pas une économie garantie par onglet.

| Cycle | Avant purge | Après purge | Après reprise | Libéré | Libéré sur le témoin |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 356,6 | 317,9 | 351,4 | 38,7 | 0,0 |
| 2 | 351,4 | 298,3 | 379,0 | 53,2 | 0,0 |
| 3 | 379,0 | 298,5 | 376,2 | 80,5 | 0,0 |
| 4 | 376,2 | 298,6 | 379,2 | 77,6 | 0,0 |
| 5 | 379,2 | 284,8 | 378,0 | 94,4 | 0,0 |

Un essai distinct avec le contrôleur du bureau et le processus Servo a laissé
la même page en arrière-plan pendant 312 secondes, sans commande de purge manuelle.
La RSS du processus est passée de 335,1 Mio à 300 secondes à 303,5 Mio à 303 secondes,
puis à 344,5 Mio après reprise. Le PID, le texte saisi et la position de défilement
ont été conservés. Le compteur Linux `write_bytes` du processus est resté à zéro.

Sur la [page statique](../engines/genez-servo/tests/idle_bench.py) masquée,
les changements de contexte volontaires du thread principal ont diminué de
48 à 12 en douze secondes. Le délai de secours passe de 250 ms à une seconde
quand toutes les vues ont accepté la purge et qu’aucune image n’est demandée.
Les événements Servo et les commandes interrompent toujours l’attente.
Cette mesure exclut les autres threads du moteur et le processus de bureau.

Le [test de visibilité](../engines/genez-servo/tests/visibility_smoke.py)
vérifie le refus de purge pendant la lecture multimédia. Le [test réseau
local](../engines/genez-servo/tests/standard_network_smoke.py) vérifie que
le corps d’une réponse HTTP et une connexion WebSocket peuvent se terminer
avant la purge. Les tests Rust de `page_process::idle` couvrent le délai de
cinq minutes, la pression mémoire, le retour sur un onglet et les réponses tardives.

### Relevé mémoire sous charge graphique

Le bureau et le contrôleur d’admission consultent la même horloge de présentation. Pendant le rendu, ils lisent la mémoire résidente (RSS) et évitent de parcourir les tables de pages dans `smaps_rollup`. La somme des RSS peut compter plusieurs fois la mémoire partagée. L’infobulle indique alors une estimation. Après 250 ms sans nouvelle présentation, le prochain relevé peut mesurer la mémoire proportionnelle (PSS). Le contrôle de la limite résidente par processus continue toutes les 500 ms. Le budget des onglets utilise la RSS si la PSS manque et la télémétrie ne publie aucune fausse valeur de PSS.

Sur une dalle 3 440 × 1 440 à 144 Hz avec une RTX 3050 Ti, le [test de parallaxe](../scripts/benchmark_parallax.py) avec l’interface et quatre phases de deux secondes a donné les résultats suivants. Les deux essais encadrent uniquement le changement du relevé mémoire. Le temps `MemorySample` comprend la file et le traitement en arrière-plan. Il ne représente pas un blocage de l’interface de même durée.

| Phase | Durée du relevé avant → après | Présentations par seconde avant → après |
|---|---:|---:|
| Repos | 13,405 → 0,144 ms | 144,28 → 144,00 |
| Mouvement | 13,375 → 0,129 ms | 143,57 → 144,07 |
| Zoom | 14,034 → 0,143 ms | 143,00 → 144,00 |
| Mouvement et zoom | 24,084 → 0,147 ms | 141,00 → 141,01 |

Chaque phase comprend un seul relevé. Ces essais courts confirment la baisse du coût du relevé. En phase combinée, six rafraîchissements restent manqués dans chaque essai. Les pointes de peinture atteignent encore 22,8 ms. Un maintien constant à 144 Hz reste à démontrer.

### Reproduire les mesures

Avec les [dépendances Servo préparées](../engines/genez-servo/README.md), utiliser un moteur de développement et le profil optimisé. Les deux commandes Python permettent d’isoler l’effet de la négociation sur le même binaire. Pour reproduire la comparaison de versions, utiliser le binaire antérieur pour les passages `--legacy`.

```sh
sh engines/genez-servo/dev-local.sh build --profile browser
export GENEZ_SERVO_EXECUTABLE="$PWD/.tooling/servo-target/browser/genez-servo"
export LD_LIBRARY_PATH="$PWD/.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu"
export GENEZ_SERVO_RENDERER=software GENEZ_AUDIO_SINK=fakesink
python3 -B engines/genez-servo/tests/scroll_patches_bench.py "$GENEZ_SERVO_EXECUTABLE" --legacy --samples 32
python3 -B engines/genez-servo/tests/scroll_patches_bench.py "$GENEZ_SERVO_EXECUTABLE" --samples 32
sh scripts/dev-local.sh test --profile browser --offline --locked -p genez-desktop \
  tiled_preparation_benchmark -- --ignored --nocapture --test-threads=1
sh scripts/dev-local.sh test --profile browser --offline --locked -p genez-desktop \
  actor_delivers_mixed_scroll_patches -- --ignored --test-threads=1
```

## Défilement à la molette et rendu de GenSpeak · 24 décembre 2026

Cette mesure historique précède le réglage du 25 décembre. Le bureau marque les crans entiers de molette. Une fois que la page a pu annuler l’événement DOM, le compositeur Servo répartit le déplacement accepté sur les présentations suivantes, pendant environ 95 ms. Les impulsions successives modifient une seule trajectoire. Les gestes précis, les deltas fractionnaires, la réduction des animations et le mode performance conservent la réponse directe. Les deux positions réelles du document permettent de prévoir la bande à envoyer. Le moteur compare les pixels conservés avant de réutiliser une image. Les différences résiduelles suivent les règles de correction décrites dans le [protocole Servo](../engines/genez-servo/README.md).

Le [test reproductible](../engines/genez-servo/tests/wheel_motion_smoke.py) utilise une page locale de lignes colorées à 640 × 480, le rendu logiciel llvmpipe et une cadence de 60 Hz. Pour trois déplacements de 96 px en valeur absolue, la dernière exécution donne les mesures suivantes.

| Mesure par cran | Direct | Lissé |
|---|---:|---:|
| Événements DOM | 1 | 1 |
| Images avec mouvement | 1 | 7 |
| Plus grand saut entre deux images | 96 px | 25 à 26 px |
| Octets d’image et de protocole | 245 948 à 245 949 | 247 076 à 247 085 |

Le transfert augmente d’environ 0,46 %. Le scénario vérifie aussi l’annulation par la page, une rafale fractionnaire et le défilement d’un conteneur imbriqué. Ces résultats ne mesurent ni la fréquence d’affichage sur un écran physique ni les performances GPU sur une page complexe.

Pour le [formulaire public GenSpeak](https://genspeak.ogen-technologies.com/), la comparaison porte sur la surface de page entière, hors barre du navigateur. Les captures Servo ont attendu 5 200 ms après la disponibilité du DOM. Pour reproduire la capture, utiliser `genez-inspect --servo --size 800x600 --wait-ms 5200 --render-png capture.png https://genspeak.ogen-technologies.com/`. Refaire l’opération à 1360x820. Les pages distantes, les polices et les pilotes peuvent évoluer.

| Fenêtre | Avant, écart moyen avec Firefox | Après, écart moyen avec Firefox |
|---|---:|---:|
| 800 × 600 | 4,858 | 2,775 |
| 1 360 × 820 | 2,944 | 1,840 |

Le calcul prend la moyenne des différences absolues des trois canaux RVB sur une échelle de 0 à 255, sans alignement ni recadrage. Il mesure seulement la proximité sur ces deux captures. Le lissage du logo, la saturation du panneau, quelques positions de texte et la barre de défilement diffèrent encore. Les tests de filtres, polices variables et SVG dans le [moteur](../engines/genez-servo/vendor/README.md) utilisent des entrées locales indépendantes du site.

## Transport des images et des entrées · 15 décembre 2026

Le [protocole de rendu](architecture.md) utilise des commandes Rust typées et une seule écriture vectorisée pour les messages d’images qui tiennent dans le socket. Les fils d’écriture préviennent leur producteur lorsqu’une file saturée retrouve une place. La communication des erreurs reste systématique. Le bureau valide les demandes de pixels et les descripteurs de synchronisation avant la présentation. Les pages rectangulaires sans effet utilisent un programme de fragment à un seul échantillon. Un programme distinct conserve le flou, les coins arrondis et l’opacité des panneaux.

### Coût du canal Unix

Le [banc local](../crates/genez-gpu/examples/channel_bench.rs) envoie une image GPU puis une libération avec leurs métadonnées et un descripteur inerte par trajet. Le test tourne sur le cœur logique 4, dans un seul fil, avec les mêmes messages préconstruits. Il comprend l’encodage, le transfert de droits, le décodage et la vérification du résultat. Les pilotes GPU, le contrôle du `sync_file` réel et l’ordonnancement entre processus sont exclus de cette mesure.

Chaque version a effectué quatre passages entrelacés de 50 500 allers-retours après échauffement. La médiane des quatre médianes par lots de 500 passe de **7,211 à 5,105 µs** par aller-retour, soit **29,2 % de temps en moins**. La médiane des p95 de ces lots passe de 7,896 à 5,475 µs. Sur le test déterministe de 1 440 cycles d’animation consécutifs, le moteur émet deux notifications d’intérêt, au démarrage et au retour au repos.

### Présentation sur Wayland

La [série mesurée](validation/transport-144hz-linux.json) reprend les quatre phases de la scène locale à la définition native de 3 440 × 1 440 sur le second écran à 144 Hz. Chaque phase sur la RTX 3050 Ti dure dix secondes. Les valeurs viennent des présentations Wayland. Le contenu avec l’interface complète occupe la zone disponible sous les barres. La vérification des couleurs s’effectue en plein écran. Les effets de la scène sont conservés dans tous les essais.

| Scène | RTX avec barres, référence | RTX avec barres, version retenue | RTX plein écran, version retenue |
|---|---:|---:|---:|
| Animation seule | 143,90 | 143,70 | 143,91 |
| Souris | 141,00 | 141,00 | 142,60 |
| Zoom | 142,50 | 142,33 | 142,90 |
| Souris et zoom | 142,39 | 142,77 | 142,87 |

Les valeurs sont en images présentées par seconde. Sur la phase combinée, les intervalles tenant en un rafraîchissement représentent **99,09 %** avec les barres et **99,30 %** en plein écran. Le p95 entre entrée et soumission est de 7,631 et 7,413 ms respectivement. Aucun transfert des pixels de la page vers le CPU, aucun rejet ni aucune perte de mesure sur ces deux passages. Les écarts entre essais ne démontrent pas de hausse globale de cadence. **144 images/s continues restent à atteindre.**

Deux passages intermédiaires avec l’ancien programme de fragment commun aux pages et aux panneaux ont donné 140,72 et 142,01 images/s avec les barres sur la phase combinée. Une variante lançant le prochain cycle avant le dessin de la fenêtre a donné 141,80 images/s sur cette phase et 140,00 sur les mouvements seuls. Le résultat ne justifie pas d’anticiper la soumission. La version retenue conserve le déclenchement après l’échange des tampons.

Sur Intel UHD TGL GT1, les phases de trois secondes en plein écran donnent **62,85 puis 63,68 images/s** avec la souris et le zoom. La référence relancée entre ces deux essais atteint 63,89 images/s. La différence avec un premier relevé à 46,60 images/s sur une version intermédiaire ne peut donc pas être attribuée au nouveau programme graphique. La page rendue par llvmpipe, avec le bureau sur Intel, atteint **5,38 images/s** pendant la phase combinée de deux secondes. Les trois chemins de présentation passent le contrôle des couleurs en plein écran.

Les exécutables de qualification utilisent le contrat `GZ/3/5/production`. Le diagnostic final confirme le confinement et l’autorisation de navigation. Un essai séparé entre le bureau retenu et le moteur précédent confirme le transfert de surfaces et les couleurs sur la RTX. Ces observations portent sur la scène locale. Le site en ligne et l’endurance de 24 h restent à vérifier séparément.

## Écran actif et cadence de présentation · 15 décembre 2026

La fenêtre lit la résolution physique et la fréquence du moniteur actif en millièmes de hertz. Elle recense les écrans lors d’un changement de sortie et au plus une fois par seconde sur une même sortie. Si le système ne fournit aucune fréquence, le retour de Wayland donne la durée nominale d’un rafraîchissement. Pendant un déplacement de fenêtre, Genez conserve le dernier écran connu jusqu’à 250 ms. Le budget à 144 Hz est de 6,944 ms par image. Le panneau **Sécurité et confidentialité → Moteur, graphisme et audio** affiche le mode et la cadence observée séparément.

Sur Wayland, le rappel de la fenêtre pilote la production. En attendant le GPU, la fenêtre peut conserver le dernier rendu si la page, les maillages et les textures de l’interface sont identiques. Toute modification visible reprend le dessin. WebRender évite de réallouer les petites données des instances sur NVIDIA. Le navigateur conserve la résolution, le zoom, les rotations, les transparences et la géométrie des calques.

Le protocole de confinement du navigateur et du moteur passe à `GZ/3/5/production`. Sur secteur, la sélection automatique exige que le GPU dédié réussisse les [essais de partage d’image et de WebGL](implementation/interactive-sites.md#facebook-et-webgl-sur-une-machine-à-deux-gpu) dans un moteur confiné. Le [périmètre d’accès aux périphériques](implementation/browser-runtime.md) a changé. `GENEZ_AUTO_OFFLOAD=0` conserve le GPU système. `GENEZ_REUSE_FRAME=0` désactive la conservation de l’image côté fenêtre.

Le calcul de la mémoire proportionnelle parcourt les tables de pages Linux. Un seul fil par coordinateur collecte ces données, avec une file limitée au nombre maximal de processus de page. Le contrôle de mémoire résidente du moteur reste indépendant toutes les 500 ms. Les mesures d’un processus qui vient de se fermer ne peuvent pas remplacer celles du suivant lors de la réutilisation de son identifiant.

### Mesure sur la scène locale

Le banc compte les nouvelles révisions confirmées par `wp_presentation`. Il rapporte aussi le délai entre l’entrée et la soumission suivante. Cette durée ne garantit pas que le nouveau pixel soit déjà visible. Sur écran à cadence fixe, chaque différence d’horodatage du compositeur est arrondie au nombre de périodes le plus proche. La plus longue série compte les intervalles successifs d’une seule période. Les périodes supplémentaires estimées, les présentations rejetées et les pertes d’échantillons empêchent de valider 144 images/s. Le compte brut par seconde peut varier légèrement aux limites des phases car les notifications sont asynchrones.

### Résultats mesurés sur le second écran

Deux sorties détectées. L’écran actif déclare **3 440 × 1 440 à 144,000 Hz**. Wayland annonce 144,001 Hz. La fenêtre et Servo utilisent la GeForce RTX 3050 Ti Laptop avec partage DMA-BUF direct. La [scène locale](../scripts/parallax_fixture.html) reproduit les mouvements d’images et de texte, les rotations et les fonds répétés avec des ressources générées. Les [neuf passages et les empreintes des exécutables](validation/parallax-144hz-linux.json) concernent cette scène. Le site en ligne reste à mesurer.

Les deux passages les plus longs durent dix secondes par phase, après deux secondes de chauffe. La surface Web mesure 3 440 × 1 440 pixels en plein écran et 3 384 × 1 352 avec les barres. Le p95 porte sur le temps entre deux images confirmées par Wayland.

| Phase | Plein écran, i/s | p95, ms | Périodes manquées | Avec barres, i/s | p95, ms | Périodes manquées |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Animations seules | 143,90 | 6,989 | 1 | 143,71 | 6,996 | 3 |
| Souris | 142,90 | 6,990 | 11 | 140,52 | 7,009 | 34 |
| Zoom | 142,70 | 7,010 | 13 | 142,30 | 7,008 | 18 |
| Souris et zoom | 143,21 | 7,011 | 8 | 142,70 | 6,997 | 13 |

**144 Hz atteints par séquences.** Les animations seules tiennent 721 intervalles de suite à pleine cadence sur le passage de cinq secondes avec les barres. En phase combinée sur dix secondes, 99,44 % des intervalles en plein écran et 99,09 % avec les barres tiennent un rafraîchissement. Les plus longues séries de cette phase durent 439 et 421 intervalles. Le délai p95 de l’entrée à la soumission suivante est de 7,454 et 7,658 ms. Aucun événement perdu, aucune présentation rejetée et aucune relecture CPU de la page pendant ces deux séries. L’objectif strict de 144 images/s continues reste ouvert. Des pointes de peinture de plus de 20 ms persistent sur certains passages.

**Comparaison à GPU identique.** Sur l’Intel UHD TGL GT1 en plein écran, avec trois secondes par phase, le cumul souris et zoom passe de 14,53 à 46,29 images/s, soit **+218,6 %**. Le p95 de l’intervalle passe de 76,346 à 27,801 ms. Le premier passage de référence, à 14,82 images/s avec un événement perdu, reste consigné. Cette comparaison utilise sa répétition sans perte. Le repli llvmpipe valide les trois couleurs témoins et atteint 5,23 images/s sur cette même phase en deux secondes. Aucun de ces deux chemins ne tient les 144 Hz à cette résolution.

**Coûts et compromis.** Les six tampons des instances WebRender sont alloués à la demande et plafonnés à 480 Kio par moteur NVIDIA. Les trois surfaces plein écran occupent 59 443 200 octets. Les deux variantes de texte, le masque et la copie préchargés représentent environ 65 ms de compilation cumulée sur une trace à froid. Ce coût passe à l’initialisation du moteur. Les relevés du suivi mémoire prennent parfois plus de 12 ms hors du fil de rendu.

Pour reproduire les passages de dix secondes avec le couple de qualification disponible localement, lancer les commandes séparément.

```sh
python3 -B scripts/benchmark_parallax.py genez --binary .tooling/qualification-tests/parallax/target/browser/genez --seconds 10 --check-pixels
python3 -B scripts/benchmark_parallax.py genez --binary .tooling/qualification-tests/parallax/target/browser/genez --seconds 10 --chrome
```

## Mesure antérieure avec le protocole GZ/3/4 · 15 décembre 2026

La [scène locale](../scripts/parallax_fixture.html) reproduit les opérations graphiques signalées sur games.ogen-technologies.com avec des textures générées, des fonds répétés et 46 conteneurs. Le banc ouvre une fenêtre plein écran sans profil utilisateur et génère les mouvements via les événements de pointeur de Genez. Les [résultats par phase](validation/parallax-linux.json) concernent cette scène synthétique. La cadence du site en ligne reste à mesurer.

### Mesures sur écran 3 440 × 1 440 à 144 Hz

Le tableau compare des phases de trois secondes, après deux secondes de chauffe. Les trois premières colonnes de mesures comptent les nouvelles révisions soumises par seconde. Les deux dernières utilisent les confirmations de présentation du compositeur Wayland.

| Phase | Référence logicielle | Nouveau logiciel | Nouveau GPU Intel | Confirmées/s sur Intel | Intervalle p95 sur Intel |
| --- | ---: | ---: | ---: | ---: | ---: |
| Animations seules | 8,51 | 12,76 | 18,59 | 18,59 | 62,45 ms |
| Souris | 4,08 | 5,69 | 14,59 | 14,92 | 69,61 ms |
| Zoom | 4,12 | 5,98 | 14,57 | 14,24 | 76,31 ms |
| Souris et zoom | 3,48 | 5,25 | 14,61 | 14,95 | 76,40 ms |

La référence utilise le moteur installé avant les modifications et un hôte instrumenté. Servo travaillait avec llvmpipe alors que la fenêtre utilisait déjà Intel. Le moteur actuel a été testé en mode logiciel forcé, puis avec le choix automatique sur secteur. Sur cette machine, la sonde du GPU dédié a échoué lors de l’initialisation EGL/GBM de la RTX 3050 Ti sous confinement (0x3001). Le GPU Intel intégré a validé le partage direct. Aucun accès supplémentaire aux périphériques NVIDIA n’a été accordé.

En phase combinée, le p95 de l’attente de la surface GPU est de 59,99 ms pour 4,55 ms de soumission de la peinture par le moteur. Les trois surfaces occupent 59 443 200 octets. Le trajet direct ne rapporte aucune relecture de pixels pour les images de navigation. La mémoire proportionnelle du processus Servo observée sur cette phase culmine à 357 Mio sur Intel contre 1 086 Mio pour la référence logicielle. La mémoire du pilote et des allocations GPU n’est pas intégralement reflétée dans la PSS.

**Cible du protocole précédent.** La cible était de 120 à 144 images/s, avec un intervalle p95 maximal de 13,89 ms et un délai p95 de 25 ms entre l’entrée et la soumission suivante. Cette dernière mesure atteint 69,04 ms en phase combinée. Elle ne permet pas d’attribuer un changement de pixel à l’entrée. Un second passage de cinq secondes par phase donne 14,52 présentations/s en phase combinée. Un événement de trace a été perdu dans la phase souris de ce second passage. Les compteurs de présentation sont asynchrones et peuvent déborder d’une phase sur l’autre. Aucune conclusion d’endurance ne peut être tirée de ces essais.

### Reproduire le banc court

Utiliser Python 3 avec Pillow et un couple bureau/moteur compilé avec la fonctionnalité `production` du même lot. Les commandes suivantes supposent une installation locale à jour.

```sh
python3 -B scripts/benchmark_parallax.py genez --binary ./target/debug/genez --seconds 5
python3 -B scripts/benchmark_parallax.py genez --binary ./target/debug/genez --seconds 5 --chrome
GENEZ_AUTO_OFFLOAD=0 python3 -B scripts/benchmark_parallax.py genez --binary ./target/debug/genez --seconds 3
GENEZ_AUTO_OFFLOAD=0 GENEZ_SERVO_RENDERER=software python3 -B scripts/benchmark_parallax.py genez --binary ./target/debug/genez --seconds 3
python3 -B scripts/test_parallax.py
```

L’option `--check-pixels` en plein écran ajoute un PNG au début de la chauffe. La fenêtre lit alors une seule image et compare trois points dont les couleurs attendues sont connues. Le repère disparaît avant la première mesure. Les lectures de vérification sont exclues du décompte des octets de relecture des phases animées. L’option `--chrome` mesure la zone de navigation entourée des onglets et des barres normales du navigateur.

Les modes `firefox` et `brave` utilisent un profil temporaire et le mouvement JavaScript de la scène. Leurs mesures `requestAnimationFrame` décrivent les rappels de la page. Seul le mode Genez expose les étapes du moteur, les notifications de présentation, les pertes de trace et la cadence effectivement demandée à la fenêtre. Vérifier la taille de surface et les mouvements reçus avant toute comparaison. En l’absence de retour du compositeur, le champ `presented_per_s` vaut `null`.

### Choix de rendu

- Avant l’ouverture d’un profil, la détection sur secteur recherche un adaptateur de démarrage et un unique adaptateur secondaire reconnu. Une sonde isolée valide le périphérique sélectionné, l’import réel d’une image issue de Servo confiné et sa synchronisation. La sélection reste fixe pendant la session. Les choix explicites du pilote sont respectés.
- Le moteur utilise le périphérique transmis par le bureau. Après autotest, il peint dans la cible partagée. Un échec de peinture directe déclenche une peinture complète et une copie GPU. Le chemin CPU demeure disponible en cas d’échec de partage.
- La cadence suit l’écran. La durée des captures et le délai de mise à disposition des images limitent le travail anticipé. La libération d’une place dans le canal de contrôle réveille le moteur lorsqu’une notification attend. Les mouvements consécutifs peuvent être regroupés entre deux événements discrets. La résolution et les effets de la page sont conservés.
- WebRender ne peut réutiliser la scène racine que si les deux flux sérialisés sont identiques et totalisent au plus 512 Kio. La mise à l’échelle et la perspective conservent la construction statique du document. Les images fixes RGBA/BGRA autorisées de 512 à 4 096 pixels par axe peuvent être découpées sur leurs marges transparentes. Le cache de géométrie contient au plus 64 références faibles par thread. Le test `engines/genez-servo/tests/retained_scene_smoke.py` vérifie l’égalité exacte des deux modes sur onze états. La comparaison avec l’ancien moteur tolère un écart d’un niveau sur au plus 0,01 % des composantes, à alpha identique, pour les arrondis de filtrage.
- La section **Moteur, graphisme et audio** distingue le moteur de la fenêtre, la cadence demandée et les présentations confirmées. Les onglets masqués conservent leur document.

## Fluidité et coût du rendu · 14 décembre 2026

Sur la scène locale animée, la version logicielle 4K passe en moyenne de **39,1 à 56,2 mises à jour de texture par seconde**. Le délai entre le clic et le changement de couleur vérifié dans la texture baisse de **27,2 %** au 95ᵉ percentile. Le bureau reste proche de 60 mises à jour par seconde en 1080p. Les [mesures brutes, empreintes et contrôles](validation/render-2026-12.json) permettent de retrouver les deux passages de chaque version.

| Résolution | Changements/s avant → après | Intervalle p95 avant → après | Clic vers marqueur p95 avant → après |
| --- | ---: | ---: | ---: |
| 960 × 640 | 60,08 → 60,05 | 18,88 → 18,07 ms | 39,03 → 34,90 ms |
| 1 920 × 1 080 | 60,10 → 60,06 | 18,79 → 18,43 ms | 39,20 → 39,35 ms |
| 3 840 × 2 160 | 39,11 → 56,22 | 30,09 → 21,57 ms | 93,43 → 68,02 ms |

Les chiffres représentent la moyenne des deux cadences ou des deux p95 de chaque version. La variabilité du système est visible en 4K. Les cadences initiales étaient de 42,91 et 35,30 changements/s, les nouvelles de 57,57 et 54,86. Les p95 du clic étaient de 74,84 et 112,02 ms, puis de 68,24 et 67,79 ms. La différence de 0,15 ms en 1080p est trop petite pour conclure à un effet sur la latence. L’objectif logiciel de trois intervalles à 60 Hz, soit 50 ms pour ce test, est atteint en 1080p et reste dépassé en 4K.

### Ce que couvre la mesure

- Linux x86_64, Intel Core i7-11800H, Mesa llvmpipe, LLVM 22.1.2, Rust 1.99.1. Le pilote logiciel et le corpus sont identiques sur les quatre passages A‑B‑B‑A. La télémétrie détaillée est coupée pendant la comparaison.
- La page locale anime deux éléments CSS et un canvas. Un clic passe dans le DOM de Servo et modifie un marqueur. Le banc reconstitue la texture à partir des mises à jour egui et vérifie la couleur obtenue. Les 480 clics envoyés ont été retrouvés dans la texture.
- Une seconde de chauffe, au moins huit secondes demandées et quarante clics par résolution et passage. Le test se poursuit jusqu’au dernier marqueur. Les deux bancs sans fenêtre déclarent une limite de texture de 4 096 pixels pour permettre la 4K.
- Les durées incluent le moteur, le transfert local, la préparation, la soumission CPU à egui et la vérification du marqueur. Le test se termine avant l’upload physique et la présentation à l’écran. Aucun périphérique DRM n’était accessible. Les performances GPU à 120 ou 144 Hz restent à mesurer.

### Coûts et mémoire

Une exécution diagnostique séparée (cinq secondes demandées, 24 clics par résolution) a relevé en 4K un p95 de 8,18 ms pour la peinture, 5,50 ms pour la lecture GL, 4,14 ms pour l’encodage et 0,10 ms pour la reconstruction côté hôte. Ces percentiles sont indépendants. La région englobante peut couvrir toute l’image lorsque deux éléments éloignés bougent. Genez compare alors les lignes GL directement dans leur ordre natif et réoriente les zones à transmettre. Sur le cas isolé d’un rectangle de 12 × 24 pixels, le moteur a lu 1 152 octets sur une image de 1 280 × 800 qui en contient 4 096 000.

| Taille | Pic PSS hôte | Pic PSS processus Servo | Pic de capacité des buffers CPU en réserve |
| --- | ---: | ---: | ---: |
| 960 × 640 | 23,92 Mio | 298,08 Mio | 4,69 Mio |
| 1 920 × 1 080 | 44,07 Mio | 324,66 Mio | 15,82 Mio |
| 3 840 × 2 160 | 117,39 Mio | 418,50 Mio | 63,28 Mio |

Les pics sont les maxima des échantillons relevés toutes les deux secondes pendant ce test. L’hôte de test inclut une copie de contrôle de la texture. La limite de 64 Mio porte sur les buffers de réutilisation partagés du navigateur. Les documents vivants, les pixels actifs, le cache de conversion et les allocations du pilote ont leurs propres durées de vie.

### Reproduire et diagnostiquer

Utiliser le même outillage et les mêmes options pour chaque état des sources. Conserver une copie du worker et du binaire de test de chaque état lors d’une comparaison. Lancer les exécutables séquentiellement, dans l’ordre référence, candidat, candidat, référence. Chaque exécution écrit son propre rapport.

```sh
sh engines/genez-servo/dev-local.sh build -j 3 --bin genez-servo \
  --config profile.dev.package.genez-servo.opt-level=3
GENEZ_SERVO_EXECUTABLE="$PWD/.tooling/servo-target/debug/genez-servo" \
GENEZ_SERVO_RENDERER=software GENEZ_AUDIO_SINK=fakesink GENEZ_RENDER_TRACE=0 \
GENEZ_PIPELINE_BENCH_4K=1 GENEZ_PIPELINE_BENCH_SECONDS=8 GENEZ_PIPELINE_BENCH_CLICKS=40 \
GENEZ_PIPELINE_BENCH_JSON=/tmp/genez-pipeline.json \
sh scripts/dev-local.sh test --offline --locked -j 3 -p genez-desktop --bin genez \
  --config profile.test.package.genez-desktop.opt-level=3 \
  --config profile.test.package.genez-infrastructure.opt-level=3 \
  --config profile.test.package.genez-application.opt-level=3 \
  render_pipeline_benchmark -- --ignored --test-threads=1
```

| Variable | Effet |
| --- | --- |
| `GENEZ_RENDER_TRACE=1` | Active le diagnostic numérique en mémoire et le rapport JSON à la fermeture du bureau. Le banc l’inclut dans chaque cas. |
| `GENEZ_CPU_LANES=1` | Limite la comparaison et la préparation des grandes images CPU à un seul fil. Valeurs possibles de 1 à 4, sans dépasser le budget automatique de la machine. |
| `GENEZ_CPU_TILES=0` | Revient à une image CPU linéaire et désactive la réutilisation circulaire des bandes. |
| `GENEZ_PARTIAL_PAINT=0` | Désactive la conservation de la cible et la lecture régionale du bureau. |
| `GENEZ_AUTO_OFFLOAD=0` | Conserve le GPU du système au lancement. |
| `GENEZ_SHARED_GPU=0` | Désactive le partage de surfaces. |
| `GENEZ_DIRECT_GPU=0` | Force la copie GPU lorsque le partage est validé. |
| `GENEZ_DYNAMIC_SCENE=0` | Conserve les transformations statiques pour les comparaisons de rendu. |
| `GENEZ_GPU_DAMAGE=1` | Essaie le blit des régions cumulées par slot. Expérimental, désactivé par défaut. |

Le journal conserve au plus 16 384 événements (131 072 en qualification) et publie les distributions, les octets et les 128 derniers événements. Chaque entrée associe l’instant monotone, l’onglet, la génération, la révision, l’étape, la durée et les octets. Les valeurs d’entrée, URL, textes, cookies et pixels en sont exclus. `lost` compte les événements évincés ou omis en cas de contention. Les mesures de la boucle d’animation couvrent les rappels du pilote. `IpcAndQueue` est le temps aller-retour résiduel après retrait des durées du producteur. `InputToNextSwap` relie la dernière entrée à une révision plus récente du même document dans la seconde suivante. Seul le marqueur du banc établit que le clic a produit le changement observé. `AfterSwap` mesure la soumission de la fenêtre racine, sans garantie d’affichage physique. `Missed` est un indicateur des intervalles entre nouvelles soumissions compris entre 1,5 et 8 périodes d’écran.

## Images animées et défilement — lot du 19 octobre 2026

Le cas signalé est le bas d'[ogen-technologies.com](https://www.ogen-technologies.com/).
L'[inspection des ressources publiques](validation/image-motion/site-observation.json)
identifie GSAP/ScrollTrigger 3.12.7, des translations et zooms, des rotations,
du flou, des masques et un fond JPEG de 5150×3433 pixels, soit environ 67,44 Mio
une fois décodé en RGBA. Elle constate aussi des lectures de géométrie alternées
avec des écritures de styles ; leur fréquence réelle n'est pas mesurée ici.
Le navigateur doit conserver les effets et la cohérence des coordonnées.

Deux coûts de présentation ont été corrigés. Le desktop conservait les imports GPU
par emplacement, mais les détruisait à la fin du bail de chaque frame : le tour
suivant réimportait donc le même DMA-BUF. Désormais le bail d'une frame et
l'import natif ont des durées de vie distinctes. La fence suit toujours le
dernier dessin de page et de flou ; l'import reste réutilisable entre frames.
Le cache est borné à trois slots par pool, deux générations et un seul onglet.
Un import sans bail actif n'est jamais choisi comme image précédente. Un
observateur faible de la durée de vie du pool permet son éviction après retrait,
à la prochaine frontière de peinture dans le contexte propriétaire. Suspension,
repli CPU et fermeture demandent aussi l'éviction.

Les plans DMA-BUF sont exportés une seule fois à l'allocation du pool. Les
frames partagent leurs descripteurs possédés par `Arc`, au lieu d'effectuer un
nouvel export PRIME à chaque capture. Les descripteurs envoyés au worker et
ceux nécessaires au premier import restent dupliqués avec une propriété explicite.

La cadence externe respecte désormais le crédit d'image après admission des
entrées. Pendant une capture lente ou une image en attente de présentation,
les ticks de fenêtre sont fusionnés ; à la reprise, le dernier est utilisé.
L'envoi reste indépendant de `needs_frame`, afin que rAF puisse démarrer une
animation depuis une page au repos. Un intérêt d'animation déjà actif ne
redéclenche plus systématiquement le rappel de réveil de la fenêtre.

Une expérience séparée classait exactement les matrices de translation et
d'échelle 2D transmises à WebRender, notamment les `translate3d(x,y,0)` courants
avec [GSAP `force3D: auto`](https://gsap.com/docs/v3/GSAP/CorePlugins/CSS/).
Les pixels restaient identiques, mais la [comparaison ABBA](validation/image-motion/abba-analysis.json)
n'a pas établi de gain. Cette modification et son binaire ont été **écartés**.
Le moteur optimisé de référence est conservé, avec ses sources et son protocole
inchangés ; les corrections livrées portent sur sa gestion dans l'hôte.

| Expérience rejetée, rendu logiciel RAW | Référence | Classement 2D expérimental |
| --- | ---: | ---: |
| 1080p, captures/s | 55,90 | 53,65 |
| 1080p, capture moyenne | 12,23 ms | 12,40 ms |
| 4K, captures/s | 13,67 | 12,50 |
| 4K, capture moyenne | 55,58 ms | 61,44 ms |

Deux essais par variante et résolution restent insuffisants pour conclure à
une significativité statistique. La tendance négative en 4K justifie de ne pas
retenir ce changement. Ce banc du worker ne mesure ni le cache d'imports GPU
ni la cadence du shell. Aucun pourcentage de gain de la version finale n'en
est déduit. Les 320 clics fonctionnels de l'expérience passent.

Le [rapport du lot](validation/image-motion.json) conserve les tests, les
comparaisons et leurs limites. La navigation Internet native est refusée par
cet environnement et aucun périphérique DRM n'est exposé. L'inspection du site
et des tests locaux d'images ne constituent donc pas une mesure du site réel
sur NVIDIA. Le banc local utilise de vraies images PNG et des styles CSS/rAF
avec easing ; il ne remplace pas une validation de GSAP/ScrollTrigger en ligne.

Pour reproduire le banc après compilation, avec les bibliothèques provisionnées :

```sh
LD_LIBRARY_PATH="$PWD/.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu" \
FONTCONFIG_FILE=/etc/fonts/fonts.conf FONTCONFIG_PATH=/etc/fonts \
GENEZ_AUDIO_SINK=fakesink \
python3 engines/genez-servo/tests/image_animations_bench.py \
  .tooling/servo-target/debug/genez-servo --output /tmp/genez-image-motion.json \
  --mode combined --capture-mode events --transport raw --renderer software \
  --build-profile browser --large-background --seconds 20 --clicks 40 --assert-live
```

Les trois régions sont contrôlées dans les pixels, avec la durée murale
d'observation Python publiée séparément : le champ historique
`pixel_observer_cpu_ms` n'est pas une mesure du temps CPU du processus. Le grand
fond est statique ; les dix images 1024×512 sont animées. Les clics sont un
contrôle fonctionnel distinct,
après la mesure : les matrices et opacités visibles sont alors figées par CSS
pour garder une cible stable entre capture et dispatch natif. Leur délai ne
mesure donc pas la réactivité pendant une animation. Le rendu animé, lui,
conserve ses animations CSS et rAF pendant tout l'échantillonnage.

La validation sur le bureau réel doit vérifier le pilote et le chemin de
présentation dans la vue Sécurité, puis répéter le même défilement du site
avec le même profil, le même viewport et le même niveau de zoom. Les résultats
logiciels ci-dessous ne justifient pas de désactiver les effets du site ou de
forcer un pilote graphique dans l'environnement de l'utilisateur.

## Présentation partagée — 19 octobre 2026

La présentation possède désormais deux chemins. Le chemin CPU prépare les
différences et les pixels egui dans un worker, avec un travail actif, un travail
en attente remplaçable et un résultat au maximum. Les clics sont transmis avant
cette préparation. Une image préparée pour un autre onglet, une autre taille
ou une ancienne texture ne peut pas modifier la texture courante.

Sur Linux avec EGL, GBM et fences natifs compatibles, le chemin GPU partage
trois DMA-BUF entre le compositeur Servo et le contexte graphique de la fenêtre.
Après validation, Servo peint directement dans la surface partagée. Une copie GPU du framebuffer reste disponible si la cible directe échoue. Les deux chemins évitent la relecture RGBA et la reconstruction d’une texture CPU. Le flou
des panneaux échantillonne une région de la même image réellement présentée.

L’adaptateur est celui de la fenêtre après la sélection au démarrage. Un autotest tente les allocations, imports,
couleurs, orientation, transparence et fences avant d'activer le partage.
Il lit une seule image diagnostique de 16×16 pixels au démarrage ; les images
de navigation empruntant ce chemin ne sont pas relues vers le CPU.

Une fence producteur précède la lecture ; une fence consommateur suit le
dernier dessin de page et de flou. L'interface interroge la première sans
attente et garde l'image précédente tant qu'elle n'est pas prête. Après deux
secondes, elle demande un repli CPU. Deux générations de trois surfaces sont
autorisées par session, avec 96 Mio par génération et 192 Mio au total. Une
ancienne génération n'est libérée qu'après confirmation du retrait effectif
des imports et signalement des fences côté moteur.

Le canal d'images Unix privé est distinct du contrôle JSONL. Ses files sont
bornées ; les descripteurs sont possédés et transférés via SCM_RIGHTS. Si le
socket ou ses délais ne sont pas disponibles, la négociation conserve stdout
RAW/delta. Les commandes restent prioritaires. Un message d'échec GPU tardif
ne peut pas annuler une capture CPU qui l'a remplacé.

Le patch local eframe rapporte les soumissions de la fenêtre principale et la
fréquence de son moniteur en millihertz. Servo reçoit `begin_frame` et cesse
d'utiliser son timer d'animation interne lorsqu'il négocie cette horloge.
`pre_present_notify` précède le swap sous Wayland. Le retour de swap est une
frontière de soumission, pas un horodatage de présentation physique. Les
viewports enfants ne produisent pas de ticks supplémentaires. Les onglets
masqués rendent leurs surfaces ; leur lecture audio reste indépendante.

Les échecs GPU reviennent au chemin CPU et sont visibles dans la vue Sécurité.
Le lot historique ci-dessous a été exécuté sans accès aux périphériques DRM. Les essais Wayland du 15 décembre figurent en tête de ce document. Les résultats et les limites de mesure figurent dans le
[rapport du lot](validation/render-shared-surfaces.json). Les mesures CPU
historiques ci-dessous décrivent les versions et binaires qui y sont cités.

Le [banc desktop](validation/render-shared/host-pipeline.json) exécute la
préparation asynchrone réelle, reconstruit les deltas egui et vérifie dans ces
pixels **100 clics par résolution**. Les trois cas dépassent 20 secondes de
mesure après échauffement. Le pilote obtenu est llvmpipe logiciel.

| Viewport | Changements de texture/s | Soumission CPU egui p95 / p99 | Clic → pixels de texture p95 / p99 |
| --- | ---: | ---: | ---: |
| 960×640 | 60,03 | 0,051 / 0,064 ms | 34,42 / 35,00 ms |
| 1920×1080 | 60,03 | 0,057 / 0,071 ms | 34,91 / 37,10 ms |
| 3840×2160 | 50,16 | 0,053 / 0,075 ms | 62,14 / 72,62 ms |

La soumission CPU exclut le travail déporté au worker, l'upload GPU et l'écran.
Le délai des clics se termine à la reconstruction des pixels de texture, avant
leur affichage physique. Ce banc n'a pas de binaire desktop de référence
équivalent ; il ne fournit aucun pourcentage de gain avant/après de l'interface.

La [comparaison ABBA](validation/render-shared/abba-analysis.json) conserve
quatre essais de dix secondes en 1080p, RAW stdout et rendu logiciel. Elle
exerce le trajet CPU historique du worker, sans partage DMA-BUF ni desktop.
Tous passent, avec 144 clics natifs validés et aucun gel supérieur à 250 ms.
La moyenne des temps moyens de capture passe de 7,584 à 7,733 ms (+1,97 %),
et la moyenne des p95 par essai de 8,330 à 9,053 ms (+8,67 %). Ces p95 moyens
ne sont pas un percentile regroupé. Deux répétitions par version ne permettent
pas d'établir une significativité statistique ; aucun gain du chemin CPU
historique n'est démontré. Les mesures GPU physiques restent distinctes.

Le chemin d’affichage doit être mesuré de bout en bout. Écrire une application
en Rust ne supprime ni le coût du rendu logiciel, ni celui des échanges entre
le compositeur Servo et l’interface native.

## Transfert différentiel du rendu

Le nouveau chemin négocie `delta_frames` entre le worker Servo et son acteur
hôte. La capture native conserve sa dernière image exacte, compare les lignes
RGBA et transmet au plus 16 rectangles disjoints. Une image dense, fragmentée,
redimensionnée ou sans référence utilisable transmet une image complète. Le
protocole RAW précédent et l'export PNG restent disponibles.

Les tampons de readback natifs sont recyclés après leur dernière utilisation
par le writer et l'historique. Le cache libre retient au plus deux allocations
et 32 Mio de capacités. Le compositeur garde sa lecture GPU vers CPU ; ce lot
réduit surtout les octets transmis entre processus et le travail répété de
préparation des zones déjà connues.

L'hôte valide les dimensions, identifiants, bases, longueurs et rectangles avant
de reconstruire l'image. Les références sont propres à une session et une
génération. Une mise à jour vide avance son identité de transport sans publier
une nouvelle texture. `PageDamage` fournit les régions exactes au desktop ;
la révision, les dimensions et une référence faible à l'allocation précédente
doivent correspondre à l'image effectivement présente dans la texture. Si une
image a été sautée ou si l'onglet a changé, la comparaison complète existante
reprend. Aucune dépendance GUI ou codec natif n'entre dans la couche application.

Les conversions opaques copient les séquences contiguës après vérification de
l'alpha ; les blocs mixtes conservent la conversion exacte d'ecolor. Les viewports
acceptent désormais 4 096 pixels par axe et 8 388 608 pixels au total, au lieu
d'un plafond de hauteur séparé de 2 048. La limite RGBA de 32 Mio est conservée.

SpiderMonkey est déjà compilé avec le JIT, Baseline, Ion et la compilation hors
thread actifs. Les seuils `u32::MAX` de son adaptateur demandent les valeurs
normales de SpiderMonkey ; ils ne désactivent pas le JIT. Le GC incrémental reste
désactivé comme dans Servo, dont les sources signalent des prébarrières
incomplètes. Ces réglages n'ont pas été modifiés pour améliorer artificiellement
un banc. Voir la [source de l'API Mozilla](https://github.com/mozilla-firefox/firefox/blob/main/js/src/jsapi.cpp)
et l'adaptateur local `vendor/servo-script/runtime/script_runtime.rs`.

### Mesures du transfert différentiel

Le [rapport du lot](validation/render-delta.json) conserve les empreintes,
commandes, contrôles et limites. Les compilations et autres bancs étaient
arrêtés. Le pilote est `llvmpipe (LLVM 21.1.8, 256 bits)` ; les mesures excluent
Internet, le GPU physique et le rafraîchissement d'un moniteur.

La [comparaison du worker](validation/render-delta/animation-runs.json) utilise
la même scène locale CSS/rAF/Canvas/WebGL, en ordre ancien/nouveau/nouveau/ancien
pour chaque viewport, avec trois secondes de mesure après échauffement. Le
client Python reconstruit le delta avant d'observer les pixels. Les valeurs
suivantes donnent l'étendue des deux essais par version, sans sélectionner
uniquement le meilleur résultat :

| Viewport, cible | Pixels CSS/rAF/Canvas par seconde, avant → après | Capture médiane ms, avant → après | Octets transmis par capture, avant → après |
| --- | ---: | ---: | ---: |
| 1920 × 1080, 120 Hz | 60,14 → 118,41–119,74 | 7,78–7,83 → 4,68–4,72 | 8 294 566 → 388 259–394 899 |
| 3840 × 2160, 60 Hz | 20,06–29,72 → 30,15 | 27,20–38,37 → 16,48–16,49 | 33 177 802–33 177 814 → 404 216–434 521 |

WebGL passe de 52,16–52,83 à 116,08–117,75 changements visuels/s dans le premier
cas. Le transfert par image diminue de 95,2–95,3 % en 1080p et 98,7–98,8 % en
4K sur cette scène clairsemée. Le premier essai ancien 4K est plus lent que le
second ; cette variation est conservée dans le tableau. Le delta ne suffit pas
à atteindre 60 images/s dans le client Python 4K en logiciel : readback,
inversion verticale, comparaison et reconstruction restent coûteux.

La [comparaison du trajet hôte](validation/render-delta/host-runs.json) emploie
**le même exécutable hôte optimisé dans les quatre essais**. L'ancien worker
négocie RAW complet, le nouveau delta ; les deux utilisent donc la même conversion
de couleurs actuelle. Elle isole l'effet du transport et des dommages vérifiés,
sans prétendre comparer deux versions complètes de l'application. Le banc
reconstruit les deltas de texture egui et vérifie les clics dans leurs pixels.
Une seconde d'échauffement précède trois secondes de mesure par format.

| Viewport, cible 60 Hz | Changements de texture/s, avant → après | CPU egui médian ms, avant → après | Clic → texture médian ms, avant → après |
| --- | ---: | ---: | ---: |
| 960 × 640 | 59,93–59,95 → 59,92–60,00 | 0,298–0,309 → 0,045–0,048 | 32,93–33,26 → 29,70–33,22 |
| 1920 × 1080 | 59,94–59,96 → 59,94–60,00 | 1,321–1,359 → 0,061–0,062 | 32,94–33,32 → 32,82–33,55 |
| 3840 × 2160 | 35,56–35,87 → 53,64–54,66 | 9,932–9,951 → 0,065–0,066 | 76,13–79,48 → 45,42–47,88 |

Les 144 clics de ces douze cas atteignent leurs pixels de texture. Le travail
CPU de préparation évité ne représente pas la totalité du temps navigateur.
Le GPU OpenGL réel, le balayage d'écran et le délai physique clic → écran ne
sont pas chronométrés. Aucun classement face à d'autres navigateurs n'est déduit.

La [validation exacte](validation/render-delta/delta-exact.json) compare chaque
pixel avec RAW natif dans dix cas : image initiale, absence de changement,
mutations locales/alpha/denses, base périmée, redimensionnement, visibilité et
navigation. Les scènes denses restent soumises au transfert complet ; les
pourcentages de réduction de ce tableau ne s'y appliquent pas.

La [vérification du défilement dense 4K](validation/render-delta/dense-runs.json)
confirme le repli complet : les 16 images effectivement changées de chaque
essai transmettent chacune 33 177 600 octets RGBA, dans les deux protocoles.
La latence médiane jusqu'aux pixels changés vaut 107,13–107,77 ms avant et
105,14–105,90 ms après. Le banc inclut lecture de `scrollY`, CRC Python et
réessais ; les premières captures encore identiques ne sont pas présentées
comme des images de défilement réussies. Ce cas ne démontre pas de gain majeur
sur une scène entièrement modifiée.

Le [banc CPU ciblé](validation/render-delta/frame-upload.json) conserve les
comparaisons sans indice/avec dommages vérifiés dans le même sens A → B.
Les cas opaques et mixtes vérifient aussi la conversion regroupée. Les chiffres
`legacy_bbox` y décrivent un algorithme historique plus ancien que ce lot ; ils
ne représentent pas à eux seuls l'application juste avant cette modification.

Pour reproduire la mesure du trajet complet avec un worker construit, puis
répéter avec le chemin de l'ancien worker :

```sh
env GENEZ_SERVO_EXECUTABLE=/chemin/absolu/genez-servo \
  GENEZ_AUDIO_SINK=fakesink GENEZ_REFRESH_RATE_HZ=60 \
  GENEZ_SERVO_RENDERER=software GENEZ_PIPELINE_BENCH_4K=1 \
  GENEZ_PIPELINE_BENCH_JSON=/tmp/host-pipeline.json \
  sh scripts/dev-local.sh test --profile browser --offline --locked \
  -p genez-desktop render_pipeline_benchmark -- --ignored --nocapture
```

## Historique — priorité de présentation et charge des onglets

Le lot suivant porte sur la préparation et la gestion des images. Le protocole
RGBA reste compatible ; aucune dépendance GUI n'entre dans les couches
application ou infrastructure.

- `FramePool` recycle au plus deux allocations RGBA par acteur, dans une limite
  de 64 Mio de capacités. Le lecteur ne récupère les octets qu'après un
  `Arc::try_unwrap` réussi : une image encore affichée reste immuable. Les caches
  supplémentaires sont libérés quand la page est masquée.
- Une image en attente dans la sortie occupe le crédit de capture de sa session.
  `poll` rend ce crédit et réveille seulement l'acteur concerné. Une interface
  occupée ne provoque plus une suite de lectures GPU et de transferts remplacés
  avant consommation. Entrées et contrôles de santé continuent à circuler.
  Les générations clôturées sont rejetées avant publication : une réponse tardive
  ne peut pas réintroduire une image fermée et évincer le crédit d'une autre page.
- `FrameUpload` compare la nouvelle image à celle effectivement stockée dans la
  texture, même si des révisions ont été sautées. Les petites différences
  gardent leur rectangle exact. Un grand rectangle clairsemé est subdivisé en
  tuiles fusionnées, avec un maximum de 16 mises à jour ; une image dense ou trop
  fragmentée garde un seul rectangle. Les blocs opaques utilisent une conversion
  contiguë ; les autres conservent exactement la conversion alpha d'ecolor.
  `FramePreparer` conserve un seul tampon de conversion, de 32 Mio au maximum,
  et ne le recycle qu'après consommation des deltas egui. La réallocation des
  pixels n'est alors plus nécessaire à chaque image ; les petites allocations
  des métadonnées restent présentes.
- Les entrées sont envoyées avant la préparation des pixels et la programmation
  des transferts de texture. L'occlusion, le focus et les coordonnées CSS
  conservent leurs contrôles.
- Les workers négociant `visibility_events` reçoivent les changements de page
  présentée. `WebView::hide/show` utilise le throttling natif de Servo : les
  animations et rAF des pages cachées sont arrêtés et leurs timers ralentissent.
  `document.hidden`, `visibilityState` et `visibilitychange` reflètent ces
  transitions. L'audio n'est pas suspendu par Genez. Un site peut lui-même réagir
  à l'événement et les logiciels programmant leur son avec des timers JS doivent
  tenir compte de leur ralentissement.

L'ouverture avec `visible=false` demande immédiatement une transition après la
création du WebView. Ce protocole ne garantit pas que chaque tout premier script
inline ait déjà observé l'état caché : la création et la navigation utilisent des
threads distincts. Les transitions établies et la reprise sont vérifiées
séparément. Un worker ancien garde son comportement compatible, sans annoncer la
nouvelle capacité.

Les limites structurelles restent le readback GPU vers CPU, le transfert RGBA
complet entre processus et le téléversement des zones modifiées. Le recyclage ne
supprime pas ces octets. Les mesures CPU ne prouvent ni un partage de texture
sans copie, ni une cadence physique d'écran, ni un classement face aux autres
navigateurs.

## Mesures du lot de fluidité

Le [rapport du lot](validation/fluidity-render-core.json) identifie les trois
exécutables installés, les contrôles et les limites. Les compilations et autres
bancs étaient arrêtés pendant les séquences ci-dessous. La charge générale de
l'hôte est enregistrée ; l'environnement utilise llvmpipe en logiciel.

Le [banc de préparation CPU](validation/fluidity-frame-upload.json) compare dans
le même exécutable optimisé l'ancien rectangle unique et la préparation adaptative
avec cache de conversion. Six échauffements précèdent 32 mesures par cas ; RGB
variés, alternance des images et alpha mixte évitent une référence monochrome
favorable. Il exclut Servo, le tube, le pilote GPU et l'écran.

| Image | Cas | Avant, médiane / p95 ms | Après, médiane / p95 ms | Octets de texture par image, avant → après |
| --- | --- | ---: | ---: | ---: |
| 1920 × 1080 | Pixels identiques | 0.352 / 0.440 | 0.390 / 0.506 | 0 → 0 |
| 1920 × 1080 | Curseur 2 × 20 | 0.372 / 0.457 | 0.368 / 0.442 | 160 → 160 |
| 1920 × 1080 | Deux pixels éloignés | 2.078 / 2.822 | 0.730 / 0.917 | 8 294 400 → 30 720 |
| 1920 × 1080 | Image opaque complète | 1.567 / 1.743 | 1.075 / 1.282 | 8 294 400 → 8 294 400 |
| 1920 × 1080 | Image avec alpha mixte | 2.636 / 2.947 | 2.502 / 2.974 | 8 294 400 → 8 294 400 |
| 3840 × 2160 | Pixels identiques | 3.069 / 3.309 | 2.990 / 3.531 | 0 → 0 |
| 3840 × 2160 | Curseur 2 × 20 | 3.028 / 3.289 | 3.106 / 3.317 | 160 → 160 |
| 3840 × 2160 | Deux pixels éloignés | 17.918 / 18.470 | 6.030 / 6.502 | 33 177 600 → 28 672 |
| 3840 × 2160 | Image opaque complète | 14.212 / 14.811 | 5.247 / 5.643 | 33 177 600 → 33 177 600 |
| 3840 × 2160 | Image avec alpha mixte | 19.036 / 23.804 | 10.245 / 11.137 | 33 177 600 → 33 177 600 |

La préparation d'une image opaque 4K passe ainsi d'environ 14,21 à 5,25 ms,
soit 2,7 fois moins de temps CPU sur ce banc. Les images identiques et les curseurs
restent surtout limités par la comparaison des pixels : le lot ne revendique
aucun gain uniforme sur tous les cas. Les octets du tableau concernent les mises
à jour de texture ; le transport interprocessus continue à recevoir une image
RGBA complète.

Le [banc du lecteur](validation/fluidity-frame-pool.json), 8 échauffements puis
48 mesures par stratégie en ordre alterné, couvre validation de l'en-tête JSON,
allocation ou recyclage, puis lecture exacte d'une source déjà en mémoire. Il
exclut le tube, Servo, la GUI et le GPU.

| Image | Lecteur avec allocation, médiane / p95 ms | Lecteur avec recyclage, médiane / p95 ms |
| --- | ---: | ---: |
| 1920 × 1080 | 0.653 / 0.805 | 0.360 / 0.419 |
| 3840 × 2160 | 12.886 / 13.536 | 2.170 / 2.542 |

Le [banc du trajet hôte réel](validation/fluidity-host-pipeline.json) utilise
Servo, son tube binaire, les acteurs, le port de page, les entrées natives et
egui. Les deltas de texture sont reconstruits pour vérifier les pixels du
compteur après chaque clic, au lieu de vérifier seulement l'image source. Une
seconde d'échauffement précède environ trois secondes de mesure par format.
Le chronomètre d'entrée commence avant l'injection des événements dans egui.

| Viewport | Changements de texture/s | CPU egui, médiane / p95 ms | Clic → pixels de texture, médiane / p95 ms | Clics vérifiés |
| --- | ---: | ---: | ---: | ---: |
| 960 × 640 | 59.92 | 0.422 / 0.504 | 33.256 / 33.568 | 12/12 |
| 1920 × 1080 | 59.93 | 1.510 / 1.886 | 30.007 / 33.560 | 12/12 |

Ce trajet exclut la soumission OpenGL réelle, la fenêtre et le balayage du
moniteur. Il ne mesure donc pas le délai physique clic → écran. Aucun gain
avant/après du trajet complet n'est déduit des deux microbenchmarks isolés.

La [comparaison d'arrière-plan](validation/fluidity-background.json) utilise la
même fixture CSS/DOM/Canvas/WebGL, le même pilote logiciel, le même profil et
l'ordre de binaires ABBA. Chaque fenêtre de 1,75 s ne demande aucune capture.
L'ancien comportement laisse le document visible et cesse seulement de capturer ;
le nouveau transmet l'état caché. Les anciennes fenêtres d'arrière-plan comptent
17 et 18 ticks CPU, les nouvelles 0 et 0 ; rAF passe de 58–59 callbacks à 0.
Avec une résolution de 10 ms par tick, zéro signifie moins d'un tick observé,
pas une consommation nulle. Les timers continuent, ralentis. Cela mesure la
charge évitée en arrière-plan, sans en déduire une hausse des FPS au premier plan.

Les [six scénarios d'animation](validation/fluidity-animations.json) confirment
59,558–60,239 changements visuels/s en CSS/rAF/Canvas et 53,235–53,989/s en WebGL
logiciel, avec 72/72 clics natifs et aucun gel supérieur à 250 ms. Le plus grand
intervalle visuel observé vaut 34,345 ms. Ces fenêtres commencent après échauffement et ne mesurent pas le premier
affichage. Ce contrôle direct du worker complète le trajet hôte, sans
chronométrer son affichage physique.

Les [contrôles de visibilité](validation/fluidity-visibility.json) vérifient aussi
la continuité des horloges HTML audio/Web Audio avec une sortie simulée explicite,
la reprise et les exports RAW/PNG cachés. Une page cachée n'offre plus de surface
de hit-test pour des interactions par coordonnées ; son défilement programmatique
DOM est vérifié dans l'intégration navigateur. Les observations initiales cachées
ne constituent pas une garantie atomique pour toute navigation.

Les 273 tests Rust de correction et les trois bancs Rust explicites passent.
Les commandes suivantes reproduisent les bancs sans créer de fenêtre ; les
résultats nécessitent le profil optimisé et un worker Servo déjà construit :

```sh
env GENEZ_FRAME_UPLOAD_BENCH_JSON=/tmp/frame-upload.json \
  sh scripts/dev-local.sh test --profile browser --offline --locked \
  -p genez-desktop -p genez-cli frame_upload_microbenchmark -- --ignored --nocapture

env GENEZ_FRAME_POOL_BENCH_OUTPUT=/tmp/frame-pool.json \
  sh scripts/dev-local.sh test --profile browser --offline --locked \
  -p genez-infrastructure -p genez-desktop -p genez-cli \
  benchmark_raw_reader_frame_pool -- --ignored --nocapture

env GENEZ_AUDIO_SINK=fakesink GENEZ_REFRESH_RATE_HZ=60 \
  GENEZ_SERVO_RENDERER=software GENEZ_PIPELINE_BENCH_JSON=/tmp/host-pipeline.json \
  sh scripts/dev-local.sh test --profile browser --offline --locked \
  -p genez-desktop -p genez-cli render_pipeline_benchmark -- --ignored --nocapture
```

## Historique — cœur de rendu du lot précédent

Le [rapport courant](validation/render-core-upgrade.json) et les [animations mesurées](validation/animation-pipeline-after.json) identifient le moteur optimisé `ed0c4721…`. Les six scénarios de 3 s observent environ 60 changements de pixels/s pour CSS/rAF/Canvas2D, et 51–54/s pour WebGL avec llvmpipe. La fixture est identique mais WebGL était absent du binaire précédent : aucun gain à charge identique ni avantage sur d’autres navigateurs n’est déduit de ces valeurs.

La cadence de capture conserve désormais sa phase au lieu d’ajouter la latence de transfert à chaque intervalle. Une capture reste en vol ; les échéances manquées sont sautées. Les entrées, réponses et changements de visibilité réveillent le gestionnaire par notification. Une sélection de page répétée ne réveille plus les autres onglets. Le pilote natif n’interroge plus Servo toutes les 16 ms au repos : son délai de secours vaut 250 ms, sans retarder les événements reçus par son waker. `GENEZ_REFRESH_RATE_HZ` fixe une cible de 24 à 240 Hz, 60 Hz par défaut ; le rafraîchissement physique du moniteur n’est pas détecté par ce réglage.

La sonde [idle_bench.py](../engines/genez-servo/tests/idle_bench.py) confirme 124 → 8 changements volontaires de contexte du thread principal sur 2 s, sur le même document statique 640 × 400 et avec le même pilote logiciel. Les deux fenêtres enregistrent 0 tick CPU à 100 Hz ; ces échantillons sous 10 ms ne prouvent pas une consommation nulle ou un gain CPU chiffré. La charge hôte diffère et les compteurs de contexte ne couvrent pas tous les threads.

WebGL 1/2 sont compilés par défaut et [leurs pixels sont vérifiés](validation/webgl-hardware-core.json). Le sélecteur réessaie la préférence haute performance lorsque le contexte par défaut expose un renderer logiciel. L’observation finale reste llvmpipe dans cet environnement sans périphérique GPU ; cela ne valide aucune accélération physique. Le readback et le transfert de texture CPU subsistent. Les opérations GStreamer du lecteur HTML et de Web Audio restent maintenant sur leurs workers propriétaires ; leur ouverture ne bloque plus le thread Script lors des tests avec session audio inaccessible. Voir [les preuves audio](audio.md).

Les chiffres suivants décrivent les lots historiques et leurs propres binaires.

## Résultats du lot de présentation précédent

Les mesures finales ont été exécutées après la compilation, les validations,
l’installation et le nettoyage, sans autre calcul lourd lancé par les agents.
Le [rapport RGBA](validation/perf-after.json) et le
[rapport PNG](validation/perf-after-png.json) identifient le même exécutable
optimisé conservé dans `.tooling/servo-target/debug/genez-servo`, profil
`browser`, SHA-256 `20cc1bd5c645f4301a6408c84abde7b9d558f43a86a336bfc1251fd06bafd0f2`.
Le pilote publié est `llvmpipe (LLVM 21.1.8, 256 bits)`, en rendu logiciel.
Chaque document utilise le même viewport de 1 312 × 788 et 24 échantillons ;
les mesures commencent après un fond effectivement peint et trois captures
d’échauffement. Le cache disque des shaders est désactivé.

Temps de capture et transmission d’une image stable, médiane / p95 :

| Document | PNG initial, profil dev | PNG optimisé, profil browser | RGBA optimisé, profil browser |
| --- | ---: | ---: | ---: |
| Article | 196,00 / 201,05 ms | 4,19 / 4,61 ms | 3,34 / 3,73 ms |
| Cartes | 416,10 / 432,43 ms | 12,08 / 12,94 ms | 3,09 / 4,21 ms |

Défilement jusqu’à la réception de pixels réellement modifiés, médiane / p95 :

| Document | Avant, PNG dev | Après, RGBA browser | Gain médian du lot complet |
| --- | ---: | ---: | ---: |
| Article | 416,70 / 436,81 ms | 15,46 / 18,95 ms | environ 27 fois |
| Cartes | 864,17 / 883,80 ms | 23,74 / 28,66 ms | environ 36 fois |

Ces gains concernent les deux documents locaux et le protocole mesuré sur cet
hôte. Ils incluent le passage d’une compilation de développement à une
compilation optimisée et l’ensemble des corrections du chemin d’affichage.
Sur le même binaire optimisé, le transport RGBA réduit à lui seul la médiane
de capture d’environ 1,26 fois sur l’article et 3,91 fois sur les cartes par
rapport au PNG. Le défilement jusqu’aux pixels modifiés en PNG optimisé prend
respectivement 18,00 et 52,84 ms en médiane. On ne peut pas attribuer tout le
gain avant/après à la seule suppression du PNG.

Le maximum observé sur les cartes reste de 131,48 ms jusqu’aux pixels modifiés,
malgré un p95 de 28,66 ms. Le premier fond non blanc arrive après environ
651 ms pour l’article et 1 231 ms pour les cartes, en rendu logiciel avec le
cache disque des shaders désactivé. Ce contrôle de fond détecte l’ancienne
image blanche ; il ne mesure ni FCP ni LCP. Les quatre séquences finales
RGBA/PNG observent zéro notification `Frame` pendant leur fenêtre au repos
de 100 ms. Cela vérifie l’absence de la boucle de notifications détectée
pendant ce lot, sans constituer une mesure prolongée de consommation CPU.

## Mesure de départ

Le rapport [perf-before.json](validation/perf-before.json) a été enregistré avant
la modification du moteur, avec le binaire identifié par son SHA-256. Le script
[render_bench.py](../engines/genez-servo/tests/render_bench.py) utilise deux
documents déterministes : un article long et une grille de cartes avec des
dégradés, du texte et un JavaScript minimal. Aucun serveur ni accès Internet
n’intervient. Les commandes de défilement passent par le véritable moteur et
leur effet est confirmé par `window.scrollY`.

Conditions : Linux x86_64, viewport de 1 312 × 788 pixels, Mesa en
rendu logiciel, binaire de développement sans symboles de débogage, 24 captures
stables et 24 défilements par document.

L’ancien binaire ne publie pas le nom du pilote GL. Le libellé historique
« OSMesa/llvmpipe » dans les rapports initiaux décrit l’intention de rendu
logiciel ; il ne constitue pas une identification indépendante du backend.
Le code utilise `SoftwareRenderingContext` et la sélection de connexion surfman.

| Mesure | Article | Cartes |
| --- | ---: | ---: |
| Capture PNG transmise, médiane | 196,0 ms | 416,1 ms |
| Capture PNG transmise, p95 | 201,1 ms | 432,4 ms |
| Défilement → capture, médiane | 205,9 ms | 442,9 ms |
| Taille PNG stable | 306 834 octets | 1 078 941 octets |
| Taille JSON/base64 stable | 409 193 octets | 1 438 669 octets |
| Analyse JSON, médiane | 0,26 ms | 0,86 ms |
| Décodage base64 côté mesure, médiane | 0,74 ms | 1,96 ms |

Le démarrage jusqu’à `ready` prend environ 11 ms. Un ping au repos prend environ
0,03 ms. La capture domine donc nettement les petits échanges de commandes.
Ces chiffres situent le chemin de présentation initial vers cinq captures par
seconde pour l’article et deux pour les cartes, avant même le téléversement de
la texture de l’interface. Il ne s’agit pas d’un compteur d’images par seconde
du compositeur Servo ni d’un comparatif avec un autre navigateur.

La première capture peut être vide, même après `Load Complete` : cet événement
signale le chargement du document, pas l’apparition effective de son contenu.
Les mesures stables excluent les captures d’échauffement. Le temps du premier
instantané n’est donc pas présenté comme une mesure de FCP ou LCP.

Une seconde exécution sur une copie du même binaire initial, identifiée par le
même SHA-256, vérifie la modification des pixels après chaque défilement :
[perf-before-visible.json](validation/perf-before-visible.json). La première
capture contient encore la position précédente ; deux captures sont nécessaires
dans les 48 cas mesurés. Le délai médian jusqu’aux pixels modifiés atteint
416,7 ms pour l’article et 864,2 ms pour les cartes, avec des p95 de 436,8 et
883,8 ms. Cette mesure renforcée sert à comparer une réponse rapide et un
changement visuel effectivement reçu.

## Architecture du chemin rapide

Le profil de compilation `browser` active également les optimisations de
production pour l’application et ses dépendances, avec `opt-level = 3`. Il
conserve une édition de liens sans LTO pour limiter les ressources nécessaires
à la construction. Une comparaison entre l’ancien binaire de développement et
ce nouveau profil mesure l’ensemble du lot, compilation comprise. Comparer les
modes `png` et `raw` sur le même binaire optimisé permet de distinguer le coût
du transport. Le rapport enregistre le profil annoncé par la commande ;
`--build-profile` permet de l’indiquer si un exécutable a été copié ailleurs.

Le chemin initial compose une page, lit ses pixels, compresse une image PNG,
encode le résultat en base64, le sérialise en JSON, le transmet par tube, puis
effectue les opérations inverses avant de créer une texture. Cette chaîne
réalise un travail de fichier d’image pour une présentation interactive.

Le protocole rapide négocie `ready.raw_frames`, puis accepte `snapshot_raw`.
La réponse `frame_raw` contient un en-tête JSON borné, suivi d’exactement
`byte_len` octets RGBA, sans séparateur final. Le format est `rgba8`, quatre
octets par pixel, lignes de haut en bas et alpha non prémultiplié. Le lecteur
vérifie le format, les dimensions et la taille avant de réserver le tampon.
Un en-tête ne peut pas annoncer plus de 32 Mio. Les captures PNG restent un
chemin d’export distinct, compatible avec les validations existantes.

Ce protocole économise la compression et le décodage PNG ainsi que le base64.
Il transmet cependant davantage d’octets : 4 135 424 octets RGBA pour ce
viewport. Il conserve une lecture du compositeur vers la mémoire centrale et
un transfert vers la texture d’interface. Il ne constitue donc pas un partage
de texture GPU sans copie.

Le moteur tente désormais un adaptateur matériel en mode `auto`, puis se replie
sur le rendu logiciel si son initialisation échoue. `ready.renderer` et
`ready.renderer_backend` décrivent le pilote réellement obtenu. Le benchmark
force le mode `software` par défaut pour comparer les modifications sur le même
type de rendu que la référence ; `--renderer auto` permet une mesure distincte
sur une machine équipée d’un adaptateur utilisable. Une option demandant un GPU
ne prouve pas à elle seule que le pilote choisi utilise du matériel.

La présentation conserve la texture allouée. Une image de même taille utilise
une mise à jour partielle, même lorsque toute sa surface a changé, afin d’éviter
une réallocation OpenGL à chaque image. Une seule image précédente permet de
calculer la zone modifiée ; des pixels identiques ne produisent aucun transfert.
Le cas de vérification d’un curseur de 2 × 20 pixels à l’intérieur d’une image de
800 × 600 réduit ainsi le transfert de texture de 1 920 000 à 160 octets. Ce
rapport décrit des octets transférés, pas une accélération temporelle mesurée.

L’interface dispose d’un rappel de réveil lorsque des événements ou des images
sont publiés. Elle n’impose plus un rafraîchissement de page au rythme de 16 ms
au repos. Un adaptateur qui n’implémente pas les réveils conserve une interrogation
de secours. Les animations d’interface peuvent toujours demander leur propre
rafraîchissement. Les événements remplaçables sont fusionnés sous charge et la
boîte de sortie conserve la dernière image de chaque session.

Une invalidation du compositeur n’émet qu’une notification jusqu’à sa prise en
compte par une capture. Sans cette fusion, une surface encore non peinte peut
réémettre continuellement `Frame` et empêcher le traitement de la commande qui
doit justement la peindre. La file native fusionne également ces notifications,
conserve l’admission des commandes en présence de seules informations de suivi,
et évalue la congestion d’après les paquets réellement écrits. Le verrou stdout
est détenu uniquement pendant l’écriture d’un paquet.

Une page non présentée ne déclenche plus de capture : l’application indique au
port de page l’onglet réellement visible, ou l’absence de page visible sur
l’accueil et dans les outils. Les demandes de nouvelle image restent en attente
pour la reprise. Ce mécanisme évite le travail de lecture et de transmission
des images cachées. Avec la capacité `visibility_events`, il transmet aussi la
visibilité native : rAF et les animations sont ralentis ou arrêtés par Servo,
et les timers JavaScript sont ralentis. Les entrées utilisateur sont envoyées
avant une capture en attente et avant la préparation des textures côté GUI.

## Présentation dans l’interface

Le [microbenchmark de présentation](validation/perf-presentation.json) compare
le renderer actuel à une reconstruction du précédent algorithme dans le même
test optimisé. Il utilise des images 1 920 × 1 080, six échauffements puis
32 itérations par cas. Il mesure le travail CPU egui et sa tessellation,
et compte les mises à jour de texture demandées. Il exclut Servo, le transfert
entre processus, le pilote GPU et l’écran.

| Cas | CPU référence, médiane / p95 | CPU actuel, médiane / p95 | Octets de texture sur 32 itérations, référence → actuel |
| --- | ---: | ---: | ---: |
| Pixels identiques | 1,93 / 2,58 ms | 0,38 / 0,87 ms | 265 420 800 → 0 |
| Curseur 2 × 20 | 1,73 / 2,42 ms | 0,40 / 0,68 ms | 265 420 800 → 5 120 |
| Toute l’image change | 1,70 / 2,32 ms | 1,77 / 2,52 ms | 265 420 800 → 265 420 800 |

Le renderer actuel ne demande aucune nouvelle allocation complète après
l’échauffement, contre 32 pour la référence, dans les trois cas. Le gain CPU
concerne surtout les petites modifications et les images identiques. Lorsque
toute l’image change, la détection des différences ajoute environ 0,07 ms en
médiane dans ce test ; le volume de pixels à transférer reste identique. Ces
résultats ne mesurent pas la durée réelle des transferts GPU.

## Audit de navigation

Le profil Standard appelle directement `Browser::begin_native`. Il délègue à
Servo le document et son réseau, puis réutilise son WebView pour les navigations
suivantes. Le rendu interne `engine.render` ne reparcourt pas le HTML dans ce
chemin. L’interprétation et l’inventaire internes restent utilisés par le
laboratoire et les profils protégés ; ils ne doivent pas être confondus avec
le chemin Standard mesuré.

`Browser::poll` borne le nombre de complétions et d’événements consommés. Les
images sont conservées par `Arc` et la boîte de sortie garde la dernière image
par session. `set_viewport` ignore une taille identique à la précédente.
`select_tab` transmet toutefois une commande de redimensionnement lors de la
sélection ; le moteur doit éviter de recréer sa surface si sa taille est déjà
correcte. Les événements de souris déplaçables, les demandes de capture et les
changements de taille peuvent être fusionnés ; les clics et les touches doivent
rester ordonnés.

## Reproduire

Depuis la racine, avec les bibliothèques Servo locales disponibles :

```sh
env LD_LIBRARY_PATH=.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu \
  LIBGL_ALWAYS_SOFTWARE=1 MESA_SHADER_CACHE_DISABLE=true \
  python3 engines/genez-servo/tests/render_bench.py \
  .tooling/servo-target/debug/genez-servo \
  --build-profile browser --transport auto --renderer software --samples 24 --warmup 3 \
  --output docs/validation/perf-after.json
```

`--transport png` force l’export historique ; `--transport raw` exige la capacité
rapide. `auto` choisit le format annoncé par le moteur. Le script conserve les
empreintes du binaire et des documents, les distributions des temps, les tailles
transmises et les positions de défilement. Les documents, le viewport et le
nombre d’échantillons doivent rester identiques entre les mesures comparées.
Pour mesurer un adaptateur matériel avec `--renderer auto`, retirez également
`LIBGL_ALWAYS_SOFTWARE=1` de la commande et de l’environnement appelant.
Une seconde mesure du défilement attend que le CRC du contenu capturé diffère
de la position précédente. Cette attente distingue la réception d’une ancienne
image et l’apparition d’un changement visuel ; elle autorise des tentatives
supplémentaires espacées de 2 ms, dans une limite de deux secondes.

Les résultats dépendent de la machine et de sa charge. Le protocole de mesure
n’inclut ni le réseau Internet, ni le transfert de texture egui, ni un écran
physique. Il ne permet pas de qualifier Genez de navigateur le plus rapide du
marché. Une comparaison indépendante exige des builds de production, le même
matériel, une session graphique et un corpus de pages commun à plusieurs
navigateurs.
