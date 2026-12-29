# Validation de genez-explorer

## Fermeture des processus Servo · 29 décembre 2026

Comparaison locale de deux paquets Ubuntu 2.2.0 sur la démo de `genez-inspect`, en rendu logiciel à 640 × 420, avec un seul moteur à la fois. Le [test de fermeture](../scripts/check_worker_exit.py) a reproduit la fuite avec la politique 5. Après suspension de Servo par `SIGSTOP` puis arrêt forcé du parent, le moteur était toujours présent après deux secondes. Le test l’a arrêté. Ce scénario vérifie le cas où Servo ne traite plus la fermeture du canal.

Sur le paquet extrait avec la politique 6, trois séries indépendantes ont suivi le moteur par `pidfd`. Le tableau donne le délai observé entre la fin de l’attente du parent et la notification de sortie de l’enfant. Une valeur nulle indique que la notification était déjà disponible.

| Fermeture | Essais réussis | Délai observé |
| --- | --- | --- |
| Sortie normale | 3/3 | 0 ms |
| `SIGTERM` au parent | 3/3 | 14,1 à 14,7 ms |
| `SIGKILL` au parent | 3/3 | 14,8 à 16,1 ms |
| `SIGSTOP` au moteur puis `SIGKILL` au parent | 3/3 | 10,5 à 30,1 ms |

Le diagnostic a confirmé `GZ/3/6/production` et le confinement actif. Une sonde dépourvue du signal de supervision a été refusée avant confirmation du démarrage. Les contrôles de rendu de l’interface et de partage WebGL sur Intel ont réussi. Ces délais décrivent les essais locaux et dépendent de la charge de la machine.

## Rendu de huit sites publics · 25 décembre 2026

L’essai compare le moteur Servo de Genez avant et après correction à Brave 1.101.68, puis à Firefox 162.0 pour Reddit, qui a renvoyé une page de blocage à Brave. La dernière série utilise `genez-inspect` extrait du paquet Ubuntu, en profil Standard avec rendu logiciel. Les navigateurs ont ouvert les pages avec le français comme langue préférée dans des profils temporaires, sans compte et sans interaction avec les bandeaux de consentement. La zone de contenu mesure 1 360 × 820 pixels à l’échelle 1.

| Page | Observation après correction |
| --- | --- |
| Facebook | Le bouton à trois points du dialogue de consentement est passé de x = 354 à x = 962, comme dans Brave. |
| YouTube | Les pictogrammes du menu latéral sont visibles. L’icône Accueil mesure 24 × 24 pixels et le texte commence à x = 72. |
| Reddit | Le logo retrouve son orange `#ff4500`. La disposition du fil et des colonnes est proche de Firefox. La demande de consentement visible sous Firefox est absente dans la capture Genez. |
| DuckDuckGo | Les blocs principaux sont alignés. L’offre d’extension affiche le logo Firefox dans Genez et celui de Brave dans Brave. |
| MDN en français | Le logo et le texte SVG circulaire sont visibles. L’épaisseur du trait et le décalage horizontal d’environ 15 pixels du décor restent différents. |
| Wikipédia, Rust et Aloa Milla | Les zones principales, images et colonnes occupent des positions proches. Des différences subsistent dans le rendu du texte, le focus du champ de recherche et les animations. |

Pour mesurer les corrections sur des éléments fixes, on calcule la moyenne des écarts absolus entre les composantes RVB d’une capture et de sa référence, sur une échelle de 0 à 255. Zéro indique une correspondance exacte. Les rectangles sont exprimés en pixels depuis le coin supérieur gauche. Ces mesures locales ne donnent pas un score pour la page entière.

| Zone comparée | Origine (x, y) | Taille | Avant | Après |
| --- | --- | --- | ---: | ---: |
| Facebook, ligne du bouton | 354, 144 | 652 × 44 | 3,21 | 0,07 |
| YouTube, icône Accueil | 24, 76 | 24 × 24 | 68,92 | 1,59 |
| Reddit, logo | 24, 17 | 76 × 22 | 56,04 | 4,67 |
| MDN, logo | 18, 112 | 83 × 24 | 45,39 | 1,58 |
| MDN, décor circulaire | 940, 234 | 404 × 318 | 0,96 | 2,01 |

Le décor MDN était absent avant la correction. Son faible contraste et le décalage des traits expliquent pourquoi la mesure brute est plus basse avec un fond vide. Il faut donc également examiner les captures visuellement.

Le chargement de certains fils Reddit atteignait la limite de 1 536 Mio du processus de rendu. Après report des images éloignées et des lecteurs en pause déclarés avec `preload="none"`, trois chargements ont abouti avec des pics résidents observés de 1 010, 1 015 et 1 021 Mio. La limite reste inchangée. Le fil, les annonces et les vidéos varient entre les chargements. Ces relevés concernent l’ouverture de la page, sans défilement prolongé.

Les huit pages publiques ont produit une capture avec le paquet final. Les essais sur Facebook et YouTube couvrent la page de consentement et les éléments visibles derrière elle. Les espaces connectés et la lecture d’une vidéo sur YouTube restent à vérifier séparément.

Les [six scénarios locaux reproductibles](implementation/qualification.md#comparer-le-rendu-des-pages-web) ont réussi avec les exécutables du paquet. Sur la grille Flexbox de référence, 28 des 64 positions différaient de Brave avant correction. Les 64 concordent après correction. Les autres contrôles couvrent les SVG dynamiques, la collection `document.all`, les dimensions de fenêtre, les requêtes de média CSS, les images adaptatives, le défilement et le préchargement multimédia.

Les 39 scripts `*_smoke.py` du moteur ont réussi en environnement de développement, avec sortie audio simulée et la bibliothèque MSE du projet. Les tests WebGL 1 et 2 ont vérifié le rendu logiciel avec Mesa. Les 68 tests Rust de l’adaptateur Servo et les 38 tests Python des scripts du projet ont réussi. Les exécutables extraits du paquet ont confirmé le confinement Linux, la navigation et deux clics DOM. La simulation de réinstallation APT a réussi.

## Microphone et appels · 25 décembre 2026

Les tests de la [fenêtre d’appel](../apps/genez-desktop/webengine/tests/test_engine.py) ont été exécutés hors écran en français et en anglais avec les périphériques fictifs Chromium. Ils couvrent l’attente du premier plan, le chargement, le chevauchement de boîtes, l’expiration, le refus et la nouvelle demande, le blocage d’un appareil dans une demande combinée et le rechargement à la même adresse. Un test local indépendant détecte un signal puis vérifie que le site doit encore demander le micro. La révocation vérifie la destruction de l’ancienne page, y compris lorsque son flux est ouvert.

Sur le formulaire public de GenSpeak, le clic au centre de **Rejoindre** atteignait la navigation du site dans une fenêtre de 1160 × 800. À 1160 × 920, le même clic a correctement soumis le formulaire. Cette hauteur est limitée par l’espace disponible sur le bureau. Sur un petit écran, il peut être nécessaire de faire défiler le formulaire.

Avec les modules extraits du paquet Ubuntu, deux profils temporaires ont rejoint le même salon privé au moyen de clics Qt sur le formulaire et sur **Autoriser sur cette page**. Chaque session a reçu une demande de micro. Le deuxième participant a rejoint le premier plus de cinq secondes après lui. Les deux connexions ont échangé de l’audio Opus. Entre deux relevés, les deux compteurs de paquets reçus sont passés de 115 à 213. Le nombre d’échantillons, l’énergie reçue et la position des deux lecteurs ont augmenté. Le retrait du micro a détruit la page et effacé les droits de la session concernée.

Les microphones étaient fictifs et la sortie audio coupée. Cet essai ne mesure ni la qualité du micro physique ni l’audibilité sur des haut-parleurs. Le test utilisait deux sessions sur la même machine.

## Fermeture des panneaux et raccourcis · 25 décembre 2026

Le test de fermeture affiche un damier derrière le panneau **Historique** à gauche et à droite. Il suit les opacités réellement dessinées jusqu’au retrait du panneau. En appliquant séparément le même fondu aux deux couches, la première image mesurée donnait 89,7 % d’opacité cumulée pour 72,5 % de contenu. Après correction, l’écart reste inférieur ou égal à deux niveaux sur 255 pendant la fermeture. Le test vérifie aussi une réouverture avant la fin du mouvement, la réduction des animations et l’absence de nouveau transfert de la texture de page.

Le test GPU vérifie l’opacité transmise au dessin natif, les quatre coins et la découpe à 125 %. Le contrôle OpenGL hors écran, rendu obligatoire avec `GENEZ_REQUIRE_GPU_PROBE=1`, a réussi sous Mesa en mode logiciel. Il compile les shaders et vérifie que les pixels de la page après retrait du flou correspondent aux pixels d’origine. Le même test a réussi avec les pilotes par défaut du poste. Le diagnostic matériel `--probe-sharing` du paquet extrait a également réussi dans une fenêtre invisible sur la page locale. La transition complète a été contrôlée hors écran. Son temps de présentation sur un moniteur physique reste à mesurer.

Les [raccourcis](guide.md#organiser-les-onglets) sont exercés avec des événements egui et un moteur de page simulé. Les contrôles portent sur les commandes reçues par la page, les trois positions d’onglets, les dialogues, l’historique désactivé, la répétition de touches, les liens, le zoom et la recherche de texte Unicode. L’espace principal totalise **667 tests Rust réussis** pour les bibliothèques et les binaires. Les 22 tests ignorés par défaut sont exclus de ce total.

Le paquet de production non signé a passé la vérification SHA-256 et la simulation de réinstallation. Les exécutables extraits ont confirmé le confinement Linux et le test Servo sur cinq vues, avec deux clics DOM. Ces vérifications laissent l’installation existante en place.

Pour exporter les vues ouvertes, en cours de fermeture et fermées dans un répertoire temporaire, exécutez cette commande depuis la racine d’un dépôt préparé.

```sh
export GENEZ_GLASS_CAPTURE_DIR="$(mktemp -d)"
CARGO_TARGET_DIR="$PWD/.tooling/dev-host" sh scripts/dev-local.sh test --offline --locked \
  -p genez-desktop --bin genez -- floating_glass physical_page_and_blur shortcut_tests wheel_zoom
```

## Langue de l’interface et enregistrement du profil · 25 décembre 2026

Les tests couvrent le changement de langue dans les deux sens, la réouverture des préférences chiffrées, les anciennes palettes sans langue et le rejet d’un code inconnu. Ils vérifient que l’onglet actif, les titres des pages, les favoris, le brouillon de couleurs et la liste des langues fournie aux sites restent intacts.

| Vue hors écran | Français | English |
| --- | --- | --- |
| Réglage de la langue | [Affichage](validation/tabs/settings-dark.png) | [Display](validation/language/settings-light.png) |
| Enregistrement du profil | [Clair](validation/language/saving-fr-light.png) · [Sombre](validation/language/saving-fr-dark.png) | [Light](validation/language/saving-en-light.png) · [Dark](validation/language/saving-en-dark.png) |
| Reprise sur fenêtre étroite | [Réessayer](validation/language/retry-fr.png) | [Retry](validation/language/retry-en.png) |

Les [tests natifs](implementation/native-ui.md#construction-et-captures) contrôlent le centrage dès la première image à 340 × 560, 900 × 620 et 1 440 × 900. Ils simulent aussi une erreur longue et vérifient les deux boutons. La suite de bibliothèques et de binaires de l’espace principal a réussi 658 tests Rust. Les 22 tests ignorés par défaut sont exclus de ce total.

Les dix tests Qt WebEngine ont réussi dans chacune des deux langues avec périphériques simulés. Ils vérifient notamment le libellé et le refus par défaut des autorisations, les appels WebRTC locaux et la fermeture de la session. Trois tests de politique et deux tests du canal de lancement ont également réussi.

Le paquet Ubuntu local non signé a passé la vérification SHA-256 et la simulation de réinstallation. Les exécutables extraits ont confirmé le confinement Linux et la navigation. Le test Servo a présenté deux images réelles, vérifié cinq vues et validé deux clics DOM. Les contrôles ont utilisé un profil temporaire avec rendu logiciel. Le paquet n’a pas été installé sur le poste.

## Accueil et barre de titre · 25 décembre 2026

L’accueil affiche la signature **Explore without the noise.** Les captures des deux palettes ont été renouvelées pour la présentation du projet et pour les tableaux des onglets et de l’identité visuelle ci-dessous.

| Accueil natif | Sombre | Clair |
| --- | --- | --- |
| 1 024 × 768 avec onglets en haut | [Aperçu](validation/brand/home-dark.png) | [Aperçu](validation/brand/home-light.png) |
| 1 280 × 800 avec les groupes à gauche | [Aperçu](validation/tabs/left-dark.png) | [Aperçu](validation/tabs/left-light.png) |

Les tests d’interface vérifient le centrage, les titres et les adresses longues à 100 %, 125 % et 200 %. Ils couvrent aussi la recherche locale par étiquette, la réorganisation de la liste, la saisie Unicode, l’effacement au clavier et les raccourcis. Le test du décor vérifie la réutilisation du maillage et sa libération en mode performance.

Les captures hors écran utilisent des profils fictifs. Le relevé système est désactivé dans ces tests, d’où les tirets à côté des deux icônes de la barre de titre. Un test dédié vérifie l’encombrement des valeurs et le texte de l’infobulle.

La [procédure de vérification](implementation/native-ui.md#construction-et-captures) sépare les deux environnements. La suite principale a réussi 651 tests Rust de bibliothèques et de binaires, avec 22 tests ignorés par défaut. Les 38 tests Python de distribution et d’outillage ont réussi. Clippy a validé `genez-desktop` et `genez-application` avec la fonctionnalité `production`.

Deux tests d’intégration ignorés par défaut ont aussi été exécutés avec le moteur de développement confiné. Un premier essai mélangeant les modes de compilation a échoué au démarrage. Après correction de l’environnement, l’attente du curseur a expiré une fois. La relance puis dix séries consécutives des deux parcours ont réussi, sans modification du délai. La cause de l’attente initiale reste indéterminée.

Le paquet de production extrait a confirmé le confinement Linux et le test de cinq vues avec deux clics DOM. Les aperçus de production ont été contrôlés à 900 × 620 et 1 344 × 800. La résolution APT a été simulée sans installation.

## Appels GenSpeak · 24 décembre 2026

Sur Ubuntu 26.04, la saisie de l’adresse publique dans la barre de Genez a ouvert le formulaire dans une seule fenêtre Qt WebEngine. Le changement d’onglet a conservé la fenêtre. La commande **Couper et fermer** et la fermeture de l’onglet propriétaire l’ont arrêtée. Un lien avec fragment a demandé confirmation.

Sur le service GenSpeak, deux sessions temporaires indépendantes sur la même machine ont rejoint un salon privé avec des micros fictifs et une sortie muette. Le deuxième participant est arrivé après plus de cinq secondes. Aux niveaux 1, 2 et 3 affichés par les deux pairs, les connexions WebRTC sont restées établies, les compteurs Opus ont progressé dans les deux sens et les deux lecteurs ont avancé avec une énergie reçue non nulle. L’essai a utilisé le réglage par défaut des interfaces WebRTC.

Les modules du paquet Ubuntu extrait ont reproduit ces résultats. Certaines demandes de permission TURN ont reçu une réponse 403 sans interrompre l’appel. Ce contrôle porte sur l’interopérabilité. Il ne valide ni les algorithmes du service, ni l’écoute sur un périphérique physique, ni la connexion entre deux réseaux qui exigent un relais TURN.

Un profil Standard de test créé en français puis rouvert avec une autre langue système reproduisait le refus des appels. Avec le paquet corrigé, le même profil ouvre le formulaire. Après activation de DNT et GPC et refus du stockage Web, Genez affiche **Autoriser cette session**. La fermeture de la fenêtre rétablit cette demande. Un serveur local a reçu les préférences de langue, le User-Agent de test et les deux en-têtes dès la première requête. Le salon privé a également fonctionné aux trois niveaux avec ces signaux activés et un User-Agent personnalisé sur un des deux pairs.

La suite Rust des bibliothèques et binaires de l’espace principal a réussi 611 tests, avec 20 tests ignorés par défaut. Les 38 tests Python de distribution et les 14 [tests locaux de la fenêtre multimédia](implementation/qualification.md#vérifier-les-appels-sans-périphériques-réels) ont réussi. L’installation du paquet local non signé a été simulée avec APT. Le navigateur extrait a confirmé le confinement Linux et réussi le test de rendu et de clics Servo.

## Sources v1.0.0 sous GPLv3 · 24 décembre 2026

Sur Ubuntu 26.04 x86-64, les trois exécutables optimisés ont validé le contrat `GZ/3/5/production`. Le navigateur et l’inspecteur affichent avec `--license` le texte complet du fichier [LICENSE](../LICENSE), y compris depuis le paquet extrait.

| Contrôle | Résultat |
| --- | --- |
| Espace Cargo principal | 650 tests réussis, formatage vérifié et Clippy sans avertissement avec la fonctionnalité `production`. |
| Distribution | 34 tests Python réussis, dont les liens et illustrations des guides, les licences des composants et le rejet d’une notice modifiée dans un manifeste signé. |
| Dépendances | 13 contrôles d’audit réussis. Les trois verrous Cargo ont été comparés à 1 689 avis RustSec, révision `16b8ab8`. Aucune vulnérabilité connue signalée et 14 dépendances distinctes signalées pour leur maintenance. |
| Paquet Ubuntu local | Somme SHA-256 vérifiée, résolution APT simulée, extraction et comparaison des textes de licence et des notices avec les sources. |
| Exécution du paquet extrait | Confinement Linux actif, cinq vues, deux clics DOM, aperçu PNG, exports SVG et PNG, échange WebSocket bidirectionnel avec cookie de profil puis fermeture. Rendu logiciel et sortie audio silencieuse. |

Ce paquet de test était non signé. L’installation et la désinstallation sur machine vierge, la répétition de la campagne étendue sur cette construction, la revue indépendante et les essais matériels et d’endurance restent à effectuer avant la [diffusion de binaires officiels](release.md#décider-de-la-diffusion).

## Campagne v1.0.0 avant la préparation GPLv3 · 24 décembre 2026

Ces résultats ont précédé l’ajout de la commande `--license` et la mise à jour des manifestes de distribution. Ils restent liés à la construction testée. La seconde campagne de régression a réussi **76 contrôles sur 76** sur Ubuntu 26.04 x86-64. Pour les répéter, utiliser les [commandes de contribution](../CONTRIBUTING.md#développer-et-tester) et le [parcours de publication](release.md). Les données de profil, chemins de compilation et journaux bruts restent hors du dépôt.

| Vérification | Résultat et périmètre |
| --- | --- |
| Navigateur et intégration | 649 tests courants réussis. La campagne étendue a aussi validé 32 scénarios fonctionnels dont les 15 tests du fichier `servo_browser.rs` avec le confinement Linux, ainsi que 30 passages CORS isolés. |
| Autres suites | 35 tests Gen Cypher, 42 tests des contrats sans le moteur complet, 78 tests natifs Servo et multimédia et 32 tests Python. Les mêmes scénarios peuvent être exécutés dans plusieurs configurations. |
| Charge et rendu | La saturation par des événements d’audit conserve les 128 résultats de page déjà en attente. Le test d’interface affiche deux images réelles et vérifie deux clics sur le DOM. |
| Médias | 100 répétitions des tests des pistes initiales et de lecture WebM ont vérifié les dimensions 160 × 96 et la durée finale de 600 ms. La sortie audio de test est silencieuse. Les six scénarios C du module MSE ont réussi. |
| Transport | Échanges WebSocket bidirectionnels en production, cookie du profil et fermeture. Les scénarios du moteur de développement couvrent aussi les messages binaires, le contrôle de flux, TLS et CSP. |
| Distribution | Extraction du paquet avec `dpkg-deb`, simulation de la résolution APT, lancement des commandes extraites et contrôle du contrat `GZ/3/5/production`. L’installation et la désinstallation sur machine vierge restent à valider. |

Le premier passage a réussi 75 contrôles sur 76. Un événement d’erreur générique de Servo a interrompu le [banc de rendu](../apps/genez-desktop/src/render_pipeline_bench.rs). L’origine de cet arrêt reste à déterminer. Les quatre mesures ont ensuite réussi en isolation puis dans la seconde campagne avec les mêmes binaires et les mêmes seuils.

Chaque vue a validé 100 marqueurs de clic dans la texture à chaque passage réussi. Cette mesure hors écran exclut l’envoi à la carte graphique et la présentation physique.

| Vue | Délai du clic simulé à la texture, 95ᵉ centile en isolation | 95ᵉ centile en campagne |
| --- | ---: | ---: |
| 960 × 640 | 35,68 ms | 36,60 ms |
| 1 920 × 1 080 | 37,23 ms | 37,65 ms |

L’audit local des trois verrous a consulté 1 689 avis RustSec sans trouver de vulnérabilité connue dans ces versions. Les contrôles des sources et licences de Cargo ont réussi selon la [configuration du projet](../deny.toml). Les correctifs ont été reconstruits à partir de 15 archives de l’espace Servo et de deux archives du navigateur. Les 29 fichiers d’origine de la bibliothèque MSE ont aussi été contrôlés.

Les avertissements de maintenance concernent 14 dépendances distinctes. Le navigateur utilise `adler`, `fxhash`, `paste`, `ttf-parser`, `zbus_names`, `zvariant` et `zvariant_derive`. Le moteur utilise aussi `paste`, ainsi que `bincode`, `chrono`, `unic-char-property`, `unic-char-range`, `unic-common`, `unic-ucd-ident` et `unic-ucd-version`. Les réévaluer lors des mises à jour des dépendances parentes et avant la diffusion des binaires.

La [qualification de production](implementation/qualification.md) exige encore les essais d’endurance, les contrôles matériels et la revue indépendante. Les mesures de performance archivées ci-dessous concernent les versions indiquées.

## Rapports antérieurs

Chaque section décrit la version testée à la date indiquée. Dans les anciens rapports publiés ici, les chemins du poste de développement ont été rendus relatifs au projet ou au dossier personnel. Les empreintes des fichiers concernés ont été recalculées dans les manifestes associés. Les mesures d’origine sont conservées.

## Panneaux des outils en mode latéral · 15 décembre 2026

Avec les onglets [à gauche](validation/tool-panels/left.png) ou [à droite](validation/tool-panels/right.png), le panneau Extensions garde ses quatre coins arrondis sur une page claire. Ces captures utilisent une page de test locale et la colonne d’onglets repliée.

Le [test de l’interface](../apps/genez-desktop/src/app/tab_tests.rs) vérifie la forme du fond et de la bordure sur l’accueil, sur une page Web et en mode performances. Avec les onglets en haut, les deux coins gauches restent droits pour se raccorder à la barre d’outils. Le [test du rendu GPU](../apps/genez-desktop/src/gpu.rs) vérifie les rayons en pixels à une échelle de 125 %.

## Dégradés CSS et fermeture du canal d’images · 15 décembre 2026

Sur [Aloa Mìlla](https://aloamilla.fr/), le moteur de production s’arrêtait à 3 360 × 1 320 lorsque WebRender préparait le dégradé conique du bouton de Noël. Sur une page locale réduite à ce dégradé, l’ancien calcul produisait 739 points de couleur, soit 1 046 blocs pour une ligne de texture de 1 024. La nouvelle interpolation produit 143 points et 206 blocs. Les dégradés plus longs peuvent occuper plusieurs lignes sans perdre les couleurs définies en CSS.

Le [test de régression](../engines/genez-servo/tests/gradient_overflow_smoke.py) contrôle la rotation du dégradé en Oklab et les pixels de trois dégradés à 1 100 points, y compris les transitions franches et le mélange de deux couleurs à cheval sur deux lignes. Il a réussi sur Intel UHD, NVIDIA RTX 3050 Ti et llvmpipe. Le premier essai NVIDIA a dépassé le délai de fermeture après les vérifications de pixels. Le second s’est terminé normalement.

Le moteur corrigé, avec confinement actif, a continué à rendre le site réel après défilement, réduction à 1 440 × 860 et retour à 3 360 × 1 320. Les exécutables installés ont également réussi le contrôle local des couleurs. Le masque CSS du bouton reste une limite distincte de Servo. Le décor recouvre son libellé.

## Haut des lettres coupé dans les titres · 15 décembre 2026

Sur une page locale reprenant les styles du titre et la police Frostbite Narrow de [OGEN Games](https://games.ogen-technologies.com/), les capitales montent à 700 unités pour une ascension déclarée de 584 unités sur 1 000. Avec un corps de 50 px, « OGEN GAMES » occupe 30 px de hauteur [avant la correction](validation/glyph-ink/before.png) et 35 px [après la correction](validation/glyph-ink/after.png). Le pied des lettres reste sur la même rangée de pixels et le rectangle DOM du titre reste identique.

Le moteur de test donne les mêmes limites verticales après correction sur Intel UHD, NVIDIA RTX 3050 Ti et en rendu logiciel llvmpipe. Le [test de régression](../engines/genez-servo/tests/glyph_overflow_smoke.py) utilise une police synthétique indépendante du site. Il vérifie les dépassements en haut et en bas, les ombres, le zoom, le changement de taille, le déplacement et le respect de `overflow: hidden`. Le glyphe de référence mesure désormais les 88 px attendus, contre 48 px auparavant.

Sur une page locale de 72 paragraphes, 312 recalculs de mise en page par version, en séries alternées après préchauffage, donnent une médiane de 0,66 ms avant et 0,65 ms après. Le 90ᵉ centile reste à 0,74 ms. Ces mesures portent sur le recalcul de mise en page uniquement.

## Compilation Linux et WebSocket · 15 décembre 2026

La compilation optimisée du bureau, de l’inspecteur et du moteur a produit le contrat `GZ/3/5/production`. Après nettoyage, le diagnostic a confirmé le confinement actif et la navigation autorisée. Avec des répertoires XDG temporaires, `./target/debug/genez --servo --smoke-test` a vérifié cinq vues, présenté deux images de 1 264 × 772 pixels et confirmé deux clics dans le DOM.

Le [test WebSocket local](../engines/genez-servo/tests/websocket_smoke.py) a réussi avec la CLI de production. Il couvre le cookie du profil, l’échange bidirectionnel et la fermeture de la connexion sur l’interface de bouclage. Pour le reproduire sur une machine préparée après [compilation](guide.md#compiler-et-lancer), exécuter la commande suivante.

```sh
python3 -B engines/genez-servo/tests/websocket_smoke.py --production ./target/debug/genez-inspect
```

Ces vérifications ciblées laissent ouvertes la qualification matérielle, les campagnes d’endurance et la revue indépendante décrites dans le [protocole Linux](implementation/qualification.md).

## Rendu Linux · politique 5 · 15 décembre 2026

Le [rapport de fluidité](performance.md) et les [relevés par phase](validation/parallax-144hz-linux.json) concernent le couple bureau et moteur `GZ/3/5/production` compilé dans le répertoire de qualification. Le banc utilise une scène locale avec 46 conteneurs, des images, des rotations CSS, du texte et des mouvements de souris. Aucune donnée de profil ni capture d’écran n’est conservée. La durée des essais ne permet pas de conclure sur l’endurance ou la cadence du site en ligne.

Les contrôles ciblés comprennent 33 tests Rust de présentation, de cadence, de sélection graphique et de confinement, 12 tests sur le suivi mémoire et les réserves d’images, un test du repère de couleurs, trois tests des primitives GL et trois tests de confinement en conditions natives. Les cinq tests Cargo [des tampons WebRender](../crates/genez-gpu/tests/instance_stream.rs) et [du cache Wayland](../apps/genez-desktop/tests/retained.rs) vérifient notamment les barrières GPU et les invalidations. Les sept [tests Python](../scripts/test_parallax.py) couvrent les critères de cadence et le PNG témoin. Clippy avec les avertissements traités en erreurs a réussi sur les quatre paquets hôtes modifiés pour le rendu. Le contrôle des correctifs reconstitue les dépendances de l’hôte et du moteur octet par octet.

Les nouveaux droits du pilote NVIDIA sont décrits dans [le modèle de confinement](implementation/browser-runtime.md). Une revue de cette surface d’attaque reste nécessaire avant diffusion. Les essais de 24 h restent réservés à l’opérateur. La qualification complète d’un lot précédent ne couvre pas cette version.

## Saisie, navigation et défilement · 15 décembre 2026

Les tests ciblés couvrent le focus du clavier, les événements IME, l’affichage du curseur, les changements de document et la barre verticale. Les [tests avec Servo](../apps/genez-desktop/src/app/live_browser_tests.rs) utilisent une page de recherche locale à 125 % et deux documents servis sur l’interface de bouclage. Ils vérifient la valeur du champ et les pixels reçus par le bureau. Le test de navigation contrôle la disparition du texte précédent et la présence du repère graphique de la nouvelle page dans la même session.

Les vérifications `text_controls_smoke.py` et `delta_smoke.py` ont réussi avec llvmpipe et le rendu partiel activé. Les 10 scénarios de reconstruction produisent des pixels identiques aux captures complètes. La vérification locale ne couvre ni un profil Google connecté ni un GPU physique.

Les aperçus montrent une page de test claire et sombre, avec les onglets [en haut](validation/scrollbar/top.png), [à gauche](validation/scrollbar/left.png) et [à droite](validation/scrollbar/right.png). Le test `root_scrollbar_preserves_the_page_in_all_three_tab_layouts` les régénère lorsque `GENEZ_SCROLLBAR_PREVIEW_DIR` désigne le dossier de destination. Les deux tests `actual_servo_` se lancent explicitement avec `--ignored`, `GENEZ_SERVO_EXECUTABLE` pointant vers le moteur de développement et `GENEZ_SERVO_RENDERER=software`.

## Schéma de déverrouillage · 15 décembre 2026

Les **57 tests ciblés** de la [grille](../apps/genez-desktop/src/pattern_ui.rs) et des [vues de profils](../apps/genez-desktop/src/profiles_ui_tests.rs) ont réussi. Le lanceur soumet une seule demande au relâchement du tracé continu. Les tests vérifient le profil sélectionné, le dernier segment du geste tactile masqué, les événements arrivant dans une même image, la sortie de grille et les interruptions. Les clics séparés, le clavier et la configuration en deux étapes gardent leur validation explicite.

| État du lanceur | Sombre | Clair |
| --- | --- | --- |
| Grille au repos, 340 × 560 | [Aperçu](validation/brand/locked-min-dark.png) | [Aperçu](validation/brand/locked-min-light.png) |
| Tracé en cours, 363 × 684 | [Aperçu](validation/pattern-ui/drawing-dark.png) | [Aperçu](validation/pattern-ui/drawing-light.png) |
| Prêt à valider après saisie point par point | [Aperçu](validation/pattern-ui/ready-dark.png) | [Aperçu](validation/pattern-ui/ready-light.png) |
| Tracé masqué | [Aperçu](validation/pattern-ui/hidden-dark.png) | [Aperçu](validation/pattern-ui/hidden-light.png) |

Les aperçus proviennent du rendu egui hors écran sur un profil fictif. Le test `unlock_pattern_visibility_is_reversible_and_never_submits_the_draft` exporte les trois états de saisie dans le répertoire indiqué par `GENEZ_PATTERN_CAPTURE_DIR`. Le geste sur écran tactile physique reste à vérifier.

## Démarrage Linux et descripteurs hérités · 15 décembre 2026

Le [test de démarrage](../apps/genez-cli/tests/worker.rs) a reproduit le refus du premier processus avant correction. Après correction, le diagnostic de production autorise la navigation avec `00-mesa-defaults.conf` ouvert. Sur une fenêtre Wayland avec profil temporaire, les quatre sondes ont appliqué le filtrage des descripteurs, Landlock et seccomp.

Les contrôles ciblés couvrent le refus d’un processus sans confirmation, les canaux privés, deux onglets Servo reliés à un serveur local et le rendu de la démo hors ligne. Les deux exports PNG de 800 × 600, avec et sans fichier Mesa ouvert, sont identiques octet pour octet. Une demande explicite d’export reçoit une image complète même lorsque les pixels sont inchangés.

Ces vérifications ciblées ne renouvellent pas la qualification complète du candidat précédent.

## Navigation et groupes d’onglets · 15 décembre 2026

**51 tests ciblés réussis**, dont 7 pour le contrôleur et les sessions et 44 pour le bureau, l’interface et la persistance. Les contrôles couvrent les trois positions, la colonne réduite, la limite de 24 onglets, les déplacements, les annulations, le défilement aux bords, le clavier et la restauration partielle des groupes. Une matrice de 98 déplacements vérifie que les groupes restent contigus. Les tests de profils emploient le service d’écriture réel avec des répertoires temporaires, y compris pour un profil protégé. Le formatage Rust, Clippy avec la fonctionnalité `production` et les avertissements traités en erreurs, ainsi que la vérification des ressources graphiques ont réussi.

| Capture de 1 280 × 800 | Palette sombre | Palette claire |
| --- | --- | --- |
| Onglets en haut | [Haut](validation/tabs/top-dark.png) | [Haut](validation/tabs/top-light.png) |
| Colonne à gauche | [Gauche](validation/tabs/left-dark.png) | [Gauche](validation/tabs/left-light.png) |
| Colonne à droite | [Droite](validation/tabs/right-dark.png) | [Droite](validation/tabs/right-light.png) |
| Colonne réduite | [Icônes](validation/tabs/compact-dark.png) | [Icônes](validation/tabs/compact-light.png) |
| Profils et paramètres → Affichage | [Navigation](validation/tabs/settings-dark.png) | [Navigation](validation/tabs/settings-light.png) |

Les [tests d’interface](../apps/genez-desktop/src/app/tab_tests.rs) injectent des entrées egui sans réseau. Les captures utilisent l’accueil natif et des onglets inactifs de démonstration. Pour les reproduire, définir `GENEZ_TABS_CAPTURE_DIR` sur un répertoire local puis exécuter `sh scripts/dev-local.sh test --offline --locked -p genez-desktop --bin genez -- grouped_layout_captures`. Les contrôles de géométrie couvrent 100 %, 125 % et 200 %. Ces résultats concernent le code source et les binaires de test. L’exécutable de lancement et le lot de qualification antérieur restent inchangés.

## Identité visuelle de Genez · 15 décembre 2026

Les neuf [sources de marque](../apps/genez-desktop/assets/brand/manifest.json) correspondent octet pour octet aux fichiers retenus de `GENEZ-Capitales`. Deux préparations successives ont produit les mêmes masques et le même manifeste. Le poids cumulé des PNG de marque embarqués passe de **23 606** à **20 488 octets**.

Les **27 tests ciblés** du bureau ont réussi. Les contrôles vérifient le centrage du symbole et du lettrage sur le sélecteur, le déverrouillage et l’onglet vide, ainsi que les proportions de la signature horizontale à 100 %, 125 % et 200 %. Ils couvrent aussi les caches de textures, les changements de palette, les commandes du lanceur, la grille de déverrouillage avec l’aide clavier ouverte et la distinction entre onglet d’accueil et site Web. Clippy avec la fonctionnalité `production` et les avertissements traités en erreurs, le formatage du bureau et `scripts/verify-design-system.py` ont également réussi.

| Capture hors écran | Palette sombre | Palette claire |
| --- | --- | --- |
| Sélecteur de profils | [363 × 684](validation/brand/profiles-dark.png) | [363 × 684](validation/brand/profiles-light.png) |
| Déverrouillage | [363 × 684](validation/brand/locked-dark.png) | [363 × 684](validation/brand/locked-light.png) |
| Déverrouillage à la taille minimale | [340 × 560](validation/brand/locked-min-dark.png) | [340 × 560](validation/brand/locked-min-light.png) |
| Accueil avec un onglet de test inactif | [1 024 × 768](validation/brand/home-dark.png) | [1 024 × 768](validation/brand/home-light.png) |

Les captures reproduisent les dessins egui avec le moteur de prévisualisation local. L’affichage de l’icône dans le bureau Linux reste à vérifier sur machine réelle. Les empreintes du candidat ci-dessous précèdent le changement de logo. Les résultats de qualification restent associés aux exécutables de ce lot.

## Rendu Linux · politique 4 · 15 décembre 2026

Le [banc court de parallaxe](performance.md) a utilisé un couple isolé bureau et moteur `GZ/3/4/production`. Les [mesures](validation/parallax-linux.json) couvrent le partage direct sur Intel et le repli logiciel. La sonde NVIDIA avait échoué sur ce lot. La campagne suivante avec la politique 5 est décrite en tête de page. Les empreintes de la politique 3 ci-dessous identifient un lot antérieur.

## Candidat Linux local · politique 3 · 15 décembre 2026

**Qualification finale en attente.** Le candidat Genez 0.1.0 utilise le contrat `GZ/3/3/production` sur Ubuntu 26.04 x86-64. Les trois parcours de 24 h et les validations physiques GPU, écran, audio et vidéo sont réservés à l’opérateur. La revue de sécurité indépendante reste à fournir. Aucun lancement de ces parcours, aucune signature officielle et aucune publication APT n’ont été effectués. Le [guide de qualification](implementation/qualification.md) décrit les mesures, l’import et la décision finale.

La compilation du profil optimisé `browser` a été comparée octet par octet aux trois fichiers de lancement. Les journaux, le SBOM et les rapports propres à cette installation sont dans `.tooling/qualification/f9b448570db43db735a3446ab0c3bf907f5a7ec34dbc5f4ec6a050790ca1609e/`.

| Copie installée | SHA-256 |
| --- | --- |
| `target/debug/genez` | `5ef34991e2998df559d6b75a8b667a4ffadd71fe4d9e49f2eb1da31500ef087e` |
| `target/debug/genez-inspect` | `d4c3b66a47c00780e299864672580945fcc54f485809da62ceff0facbb577b8e` |
| `.tooling/servo-target/debug/genez-servo` | `35eb505028501eda4374f398966f4026d9f08e8600eff1f8bb11e02e73eaae34` |

### Contrôles automatisés

Le [bilan local au format JSON](validation/qualification-linux-2026-12-15.json) donne les résultats par groupe, les empreintes des programmes et les identifiants des rapports. Les **72 étapes de régression ont réussi**. Le contrôle `production` renvoie `BLOCKED` pour sept pièces manquantes, soit les trois journaux d’endurance, les trois validations physiques associées et la revue indépendante.

| Contrôle | Résultat et portée |
| --- | --- |
| Tests ciblés | 10 contrôles hôte, un test du stockage média anonyme et 11 tests Python de qualification réussis |
| Navigateur | 563 tests ordinaires, 25 tests fonctionnels explicitement activés et quatre mesures optimisées réussis |
| Gen Cypher | 35 tests réussis, dont les vecteurs de compatibilité |
| Servo | 39 tests de contrat, 71 tests du moteur et de ses modules, 17 tests du module multimédia dans sa configuration autonome |
| Intégrations | 21 scénarios Servo, 30 passages CORS isolés, deux clics DOM avec le navigateur de production et 200 clics détectés dans les textures hors écran |
| Transformations | Huit étapes avec égalité exacte des pixels et des mesures DOM selon la référence llvmpipe LLVM 22.1.2, 78 vérifications du pointeur |
| Confinement | Les quatre rôles ont confirmé leur protection dans la session autorisée. En environnement restreint, le refus des sockets Unix bloque la navigation. Les deux diagnostics imposent la politique malgré `GENEZ_SANDBOX=0`. La détection des périphériques ne valide pas leur fonctionnement. |
| Outillage | 14 tests Python, vérification des ressources graphiques, formatage des trois espaces Cargo et Clippy strict sur les cibles contrôlées |

Ces nombres décrivent chaque groupe séparément. Certaines vérifications se recoupent entre configurations. La suite étendue emploie le moteur de développement isolé et un son simulé pour les scénarios automatisés. Les quatre mesures de présentation optimisent le code hôte. Les mesures de clic vérifient les mises à jour des textures en mémoire. Elles ne mesurent ni le transfert physique au GPU ni l’affichage à l’écran.

### Corrections vérifiées

- Le bureau et la CLI utilisent le moteur du même répertoire de compilation. Le contrôle de qualification détecte les changements de sources, de bibliothèques et de copies installées. L’import des mesures recalcule les indicateurs depuis le journal. Des tests synthétiques rejettent notamment les résumés incohérents et les journaux tronqués.
- Dans le panneau Historique, la première tabulation passe du titre à « Fermer ». La deuxième atteint le réglage de conservation sans effacer la session.
- La politique Linux donne à Servo le droit de lister le répertoire privé des alias de polices. Le contrôle vérifie que les fichiers privés et le cache restent protégés. Le test d’Arial compare les métriques du DOM et du canevas pour les quatre variantes, avec des contrôles sur les familles génériques.
- Le serveur local n’observe plus de requête spéculative pour le script bloqué par CSP. Les deux variantes, en-tête HTTP et balise `meta`, vérifient aussi le contenu après chargement.
- Le test de lecture WebM attend à la fois les dimensions, l’état de préparation du lecteur et la réception de l’événement DOM `loadedmetadata`. Le moteur met cet événement en file après la mise à jour des propriétés. Trois exécutions isolées ont confirmé la réception, le clic, la lecture, les changements de pixels et la fin de la vidéo.
- Une répétition avec une clé Ed25519 éphémère a vérifié la préparation, le manifeste de schéma 2, la signature et l’activation dans un répertoire temporaire. Elle portait sur des copies des trois fichiers ci-dessus. Les tests isolés vérifient également le rejet de versions hétérogènes, la détection des modifications et le retour à la version précédente.

### Audit local et sujets à revoir

Les treize contrôles d’audit ont réussi avec la base locale RustSec `e38d1f9528843c0beafa140dfd9f646e74728dec`. Aucun avis de vulnérabilité correspondant n’a été trouvé dans les trois résolutions Cargo. Les contrôles de licences, de sources et d’interdictions de cargo-deny ont réussi. L’inventaire contient 1 272 composants, dont 105 paquets Linux installés. Les contrôles de provenance couvrent SpiderMonkey, 13 archives côté Servo, une archive côté hôte et 29 fichiers natifs MSE. La compilation signale encore des avertissements dans les dépendances Servo locales.

Les 15 avertissements de maintenance concernent 14 paquets distincts. Le tableau indique les chemins relevés avec `cargo tree` pour la cible Linux et les dépendances normales activées en production. La présence dans l’arbre ne suffit pas à prouver qu’une fonction est exécutée.

| Groupe à examiner | Paquets signalés | Chemins observés |
| --- | --- | --- |
| Compression et sélecteurs | `adler`, `fxhash` | `miniz_oxide`, `selectors` |
| Génération de code | `paste` | `boa_engine` et `boa_string` côté hôte. Également dans le verrou Servo, absent de son arbre normal Linux. |
| Polices | `ttf-parser` | `owned_ttf_parser` |
| Accessibilité et D-Bus | `zbus_names`, `zvariant`, `zvariant_derive` | AT-SPI, AccessKit et `zbus` |
| Sérialisation et dates | `bincode`, `chrono` | WebRender et les modules Servo réseau, script et outils de développement |
| Motifs d’URL | `unic-char-property`, `unic-char-range`, `unic-common`, `unic-ucd-ident`, `unic-ucd-version` | `urlpattern` via `unic-ucd-ident` |

L’audit automatisé doit être renouvelé si sa base a plus de sept jours. La qualification exige en complément la revue indépendante des dépendances, du code local, du confinement et des bibliothèques natives.

## Candidat antérieur · politique 2 · 15 décembre 2026

**Décision en attente.** Le contrôle `production` renvoie `BLOCKED`. Les régressions étendues, la revue indépendante et les attestations matérielles sont absentes. Les trois parcours de 24 h sont réservés à l’opérateur. Aucune campagne n’a été démarrée. Le [guide de qualification](implementation/qualification.md) décrit leur déroulement.

La compilation optimisée Ubuntu 26.04 x86-64 a produit les trois exécutables sous le contrat `GZ/3/2/production`. Les SHA-256 des copies installées sont identiques à ceux des sorties Cargo. La compilation conserve des avertissements dans les dépendances Servo modifiées localement. Le générateur des liaisons a utilisé le Python disponible quand `uv` était indisponible.

| Contrôle réalisé | Résultat et portée |
| --- | --- |
| Confinement | Les quatre rôles ont confirmé la protection dans la session Linux autorisée. En environnement restreint, le refus des sockets Unix a bloqué la navigation dès le rôle script. Dans les deux cas, `GENEZ_SANDBOX=0` n’a pas désactivé la politique. |
| Tests ciblés | Neuf tests Rust côté hôte, un test du stockage média anonyme et huit tests Python sur données synthétiques réussis. Les deux vérifications natives séparées couvrent les restrictions du processus et le rejet d’un démarrage sans acquittement. |
| Statique | Clippy strict sur les cibles hôte modifiées avec la fonctionnalité de production. Vérification du formatage des trois espaces Cargo et de `git diff --check`. |
| Dépendances | Base RustSec `e38d1f9528843c0beafa140dfd9f646e74728dec`. Aucun avis de vulnérabilité correspondant après correction dans les trois résolutions. Les contrôles cargo-deny des licences, interdictions et sources passent. |
| Provenance | Vérification de l’archive SpiderMonkey, des correctifs reconstruits depuis 13 archives côté Servo et une côté hôte, et des 29 fichiers natifs du module MSE. Inventaire de 1 272 composants, dont 105 paquets Linux installés. |
| Scénario | Syntaxe JavaScript vérifiée et génération puis décodage des deux fichiers temporaires WebM par FFmpeg. Ces contrôles ne valident ni la lecture en fenêtre, ni la sortie physique, ni une campagne continue. |

Les avertissements de maintenance concernent `adler`, `fxhash`, `paste`, `ttf-parser`, `zbus_names`, `zvariant` et `zvariant_derive` dans le navigateur. Côté Servo, ils concernent `bincode`, `chrono`, `paste`, `unic-char-property`, `unic-char-range`, `unic-common`, `unic-ucd-ident` et `unic-ucd-version`. Les fichiers de verrouillage incluent aussi des dépendances de développement. Une revue de leur usage effectif, des décodeurs, des pilotes et du code local reste nécessaire.

Les résultats privés se trouvent sous `.tooling/qualification/de201a04b18d821b20f745fc3154e32a4800421528dc210f2decd2043cd359f0/`. Les mesures historiques ci-dessous concernent des compilations antérieures.

## Profils, contrôles et confinement · 15 décembre 2026

Les essais ciblés couvrent le verrouillage, la clôture des écritures, l’ouverture sélective après interruption, les favoris chiffrés, les générations obsolètes, la libération des images, les raccourcis, le filtrage des adresses locales et la reprise de téléchargements. Un test empêche la fermeture du sélecteur de reprise d’autoriser une navigation automatique au redémarrage suivant.

Sur Linux x86_64 avec confinement actif, la démo hors écran a présenté deux images de 1 264 × 772 et deux clics DOM. Les scénarios réels Servo de recherche Unicode, cookies et historique, proxy indisponible, CORS et reprise après blocage ont réussi ensemble. Une exécution antérieure de CORS a renvoyé une erreur générique. Neuf reprises isolées et le dernier passage groupé ont réussi. L’origine de cet incident reste indéterminée.

Le [relevé logiciel sous confinement](validation/servo-confined-software-2026-12-15.json) correspond à une exécution courte sur llvmpipe. Chaque cas comporte quatre secondes de mesure et douze clics reconnus dans les pixels. Les valeurs sont des observations de cette scène locale, sans comparaison contrôlée avec une autre version.

| Taille | Mises à jour de texture par seconde | Délai médian clic → texture | Délai maximal |
| --- | ---: | ---: | ---: |
| 960 × 640 | 59,75 | 25,31 ms | 39,13 ms |
| 1 920 × 1 080 | 59,95 | 25,27 ms | 38,20 ms |
| 3 840 × 2 160 | 59,24 | 40,58 ms | 91,61 ms |

La mesure exclut le transfert GPU et l’écran. Aucun périphérique DRM n’était exposé. La vérification de visibilité a également couvert les alternances rapides entre page visible et page masquée. Pour reproduire le test de texture, reprendre la [commande de mesure](performance.md) avec `GENEZ_SANDBOX=1`, `GENEZ_PIPELINE_BENCH_SECONDS=4` et `GENEZ_PIPELINE_BENCH_CLICKS=12`.

Les trois exécutables de développement ont annoncé le protocole 2. La signature Ed25519 et l’activation ont été exercées dans un répertoire temporaire avec une clé d’essai. Les tests de distribution vérifient également le rejet d’un jeu de binaires incompatible, d’un inventaire modifié et d’une mauvaise signature, ainsi que le retour à une version antérieure. Consulter le [guide du runtime](implementation/browser-runtime.md) pour les limites du déploiement.

## Rendu, saisie et mémoire · 14 décembre 2026

**122 tests Rust ciblés réussis**, dont un essai d’intégration explicite avec un processus Servo. Les [mesures et contrôles de pixels](validation/render-2026-12.json) et le [protocole de comparaison](performance.md) complètent les tests. La suite intégrale et la compilation de toutes les cibles restent hors de ce périmètre.

| Périmètre | Cas réussis | Contrôles |
| --- | ---: | --- |
| Bureau | 59 | Préparation, conversion alpha, sauts de révision, bandes circulaires, flou, pointeurs, panneaux, mise en veille |
| Application | 2 | Partage des pixels et maintien du document sans image |
| Infrastructure | 40 | Messages, bornes, pression sur la file, budgets, rythme, surface et descripteurs |
| Frontière GPU | 1 | Réveil sur signal et échéance, sans consommation du descripteur original |
| Adaptateur Servo | 19 | Horloge, protocole, régions, orientation GL, translation et rotation des slots |
| Intégration de visibilité | 1 | Quatre cycles avec horloge de fenêtre simulée à 120 Hz, état JavaScript conservé et image complète au retour |

La scène statique utilise une page locale sans serveur. Le cas de visibilité vérifie également qu’une demande explicite de capture en arrière-plan ne publie aucune image. Ce cas et le test du bureau `--servo --smoke-test` ont aussi réussi en mode de repli avec `GENEZ_CPU_TILES=0` et `GENEZ_PARTIAL_PAINT=0`. Les tests de sockets Unix et de transfert de descripteurs nécessitent que les paires de sockets locales soient accessibles.

Les dix cas de `delta_smoke.py` reproduisent les pixels des captures complètes. Le test `retained_paint_smoke.py` vérifie les lectures successives sans capture complète intermédiaire, le canvas, l’opacité, les transformations, un élément collant, la molette annulée puis autorisée et quatre bandes de défilement. Les huit étapes de `image_transform_regression.py --pointer` conservent les pixels et la géométrie DOM de la version de référence. Le test `--servo --smoke-test` traverse cinq vues et vérifie deux clics sur le compteur du document.

Pour reproduire les tests en intégration avec le moteur déjà construit, exécuter depuis la racine du dépôt.

```sh
export GENEZ_SERVO_EXECUTABLE="$PWD/.tooling/servo-target/debug/genez-servo"
export GENEZ_AUDIO_SINK=fakesink GENEZ_SERVO_RENDERER=software
GENEZ_RENDER_TRACE=1 sh scripts/dev-local.sh test --offline --locked \
  -p genez-desktop --bin genez visible_static_page -- --ignored --test-threads=1
python3 -B engines/genez-servo/tests/retained_paint_smoke.py "$GENEZ_SERVO_EXECUTABLE"
GENEZ_PARTIAL_PAINT=1 python3 -B engines/genez-servo/tests/delta_smoke.py \
  "$GENEZ_SERVO_EXECUTABLE" --output /tmp/genez-deltas.json
```

La machine de validation ne possède aucun périphérique DRM exposé. La vérification matérielle reste à mener sur GPU intégré et dédié, en 1080p à 120 et 144 Hz puis en 4K à 60 Hz. Comparer les modes par défaut, dessin direct et blit régional séparément. Vérifier les changements de taille, les onglets, l’orientation, l’alpha, les erreurs de synchronisation et le repli logiciel avant toute activation par défaut des prototypes.

## Profils, historique, cookies et réseau · 14 décembre 2026

**81 tests ciblés distincts ont réussi** pour ce lot, en comptant chaque cas une seule fois malgré les relances. Certains vérifient aussi la migration XGEN du lot précédent. Les décomptes des deux lots se recoupent.

| Périmètre | Tests réussis |
| --- | ---: |
| Domaine, politiques de sécurité, analyse et validation des routes | 27 |
| Application, cookies, navigation et restauration | 19 |
| Infrastructure, stockage, migration, suppression, réinitialisation et routage | 17 |
| Desktop, sélecteur, service de profils et commandes des panneaux | 15 |
| Intégration avec des processus Servo réels en rendu logiciel | 3 |

Le test d’interface reproduit le tracé principal et la double saisie du schéma global. Le worker valide le signal de redémarrage avant la lecture de l’événement par la fenêtre. La reprise du nettoyage utilise des installations temporaires, avec une clé neuve et des fichiers témoins à préserver. Le redémarrage graphique complet par remplacement de processus reste à vérifier.

Les essais locaux avec Servo couvrent la redirection HTTP, le partage entre deux onglets, `HttpOnly`, `document.cookie`, l’omission des identifiants, CORS, la purge, la suspension puis la reprise de l’historique, HTTP CONNECT et WebSocket. La coupure du proxy ne génère aucune requête au serveur direct. Les tests SOCKS5 vérifient l’authentification et la transmission du nom de la destination au proxy. Le test VPN vérifie le refus d’une interface absente. Aucun tunnel actif n’a été testé.

Les commandes suivantes ciblent les essais réseau qui ouvrent des sockets locales. Elles nécessitent le moteur à jour pour les tests Servo.

```sh
sh scripts/dev-local.sh test --offline --locked -j 2 -p genez-infrastructure --lib routes::tests -- --include-ignored --test-threads=1
GENEZ_SERVO_RENDERER=software sh scripts/dev-local.sh test --offline --locked -j 2 -p genez-cli --test servo_browser -- --ignored --test-threads=1 profile_cookies_and_history_in_real_servo_tabs profile_proxy_route_in_real_servo_fails_closed native_cors_preflight_and_credentials_modes_enforce_server_headers
python3 engines/genez-servo/vendor_patch.py --check
```

Le contrôle du patch reconstruit les sources modifiées à l’octet près à partir des dix archives vérifiées. Seul l’exécutable du worker Servo a été reconstruit pour les essais d’intégration. Les tests ciblés du desktop utilisent le binaire de test. La suite intégrale et la construction complète du navigateur restent hors de ce lot.

## XGEN v7 · 14 décembre 2026

**70 tests ciblés distincts ont réussi** sur les sources, avec des profils et clés fictifs. Le décompte exclut les relances et le générateur temporaire des fichiers v3.

| Périmètre | Tests réussis |
| --- | ---: |
| Gen Cypher 7.0.0, vecteurs JavaScript, refus des suites antérieures et XGF3 | 3 |
| Adaptateur XGEN, stockage de profils, migration et cache des clés | 40 |
| Desktop, service de profils, palette et parcours de protection par schéma | 27 |

Les fichiers v3 proviennent du code Genez `b01c84e2ed5fe0a8fdae662dabd79c1a0e533981`. Les tests couvrent les profils avec et sans schéma, les sessions, l’apparence, les clés invalides ou absentes, les fichiers altérés, le verrouillage concurrent et la reprise après une interruption. Le test à deux instances vérifie qu’un changement de protection invalide l’accès en cache.

Un contrôle croisé a utilisé le bundle `bin/index.cjs` de Gen Cypher 7.0.0. JavaScript a déchiffré 2 185 octets produits par l’adaptateur Rust. Le [fichier produit en retour](../crates/genez-infrastructure/tests/fixtures/xgen-v7-js.xgen) est relu dans le test Rust `v7_javascript_file_authenticates_with_the_browser_context`. Les [sources intégrées](../gen-cypher/README.md) et le [déroulement de la migration](implementation/xgen-local-storage.md) sont documentés séparément.

Le formatage et la vérification des différences passent. Clippy signale des avertissements de style dans les sources du fournisseur et le lecteur historique. Sur le desktop et l’infrastructure, les avertissements sont situés dans les fichiers de rendu préexistants `gpu_presentation.rs`, `page_process.rs`, `browser_view.rs` et `gpu.rs`. Le contrôle strict avec `-D warnings` échoue. Cette validation ciblée n’inclut aucune reconstruction du navigateur installé ni de Servo.

## Images animées et défilement · 19 octobre 2026

Le [rapport du lot](validation/image-motion.json) identifie les correctifs,
les sources, les exécutables et les mesures. L'import natif d'un slot GPU
survit maintenant au bail de sa frame, les plans du pool sont exportés une
seule fois et les ticks de présentation attendent le crédit d'image après
admission des entrées. Une expérience distincte de classement des matrices
WebRender a été écartée après mesures. Le worker optimisé initial est conservé
et son protocole reste compatible avec les changements hôtes.

**323 tests Rust hôtes passent** : 194 desktop, 119 infrastructure et 10 GPU.
La reconstruction authentifiée du patch final passe : dix archives et 2341
fichiers. La [revue de compatibilité](validation/image-motion/final-worker-reuse-review.json)
confirme que le worker sélectionné correspond aux sources restaurées.

La [régression de transformations](validation/image-motion/transforms-after-report.json)
conserve exactement les pixels RGBA et les coordonnées DOM dans huit positions
de défilement : translations, échelles, réflexion, échelle nulle, rotation,
inclinaison minuscule, perspective, clips et éléments sticky. Les
[78 clics natifs](validation/image-motion/transform-pointer-stages.json)
passent également. Les six [régressions du moteur réel](validation/image-motion/native-regressions.json)
passent, dont texte, WebGL, MSE, pointeurs, deltas et médias. Le smoke desktop
vérifie cinq vues, deux images présentées et deux clics DOM.

L'[inspection du site signalé](validation/image-motion/site-observation.json)
repère GSAP/ScrollTrigger et un fond de 5150×3433 pixels. La navigation native
en ligne est refusée par le système de cette session :
[le document d'erreur et le refus des sockets](validation/image-motion/site-native-before.json)
sont conservés. Aucun périphérique DRM n'est exposé. Les tests locaux et les
mesures en rendu logiciel ne certifient donc pas le défilement réel du site,
le partage DMA-BUF ni le gain sur une RTX 3050. L'audio des tests utilise
explicitement `fakesink`.

L'[expérience ABBA](validation/image-motion/abba-analysis.json) conserve huit
essais et 320 clics fonctionnels réussis, avec une tendance négative en 4K.
Son ajustement WebRender n'est pas livré. Cette expérience ne mesure pas les
corrections hôtes conservées et ne démontre aucun gain de leur cadence.

Le desktop et la CLI optimisés sont installés aux chemins habituels ; le
worker validé est réutilisé à l'identique. Le smoke passe encore après nettoyage,
avec les trois empreintes vérifiées. **5,09 Gio** sont libérés et le projet
occupe **1,45 Gio**. Fermer l'ancienne instance puis `./target/debug/genez`
utilise cette version sans recompiler.

## Historique — Surfaces partagées et préparation asynchrone

Le [rapport du lot](validation/render-shared-surfaces.json) identifie les sources,
les binaires optimisés construits et ceux installés après suppression des symboles.
**422 tests Rust passent** : 57 applicatifs, 14 CLI, 192 desktop, 115 infrastructure,
10 natifs GPU et 34 du moteur sans son runtime lourd. Les tests ajoutés couvrent
les bases de textures asynchrones, l'ordre des images après masquage et nouvelle
session, les crédits de capture, les retraits de pools rejetés, les redimensionnements
successifs, les fences et les limites du protocole. Le shader, l'orientation,
l'alpha et le flou sont vérifiés avec EGL logiciel.

Les six régressions du [moteur réel](validation/render-shared/native-regressions.json)
passent : champs de texte, WebGL 1/2, cycle de vie MSE, pointeurs, deltas exacts
et médias. La sortie audio utilise explicitement `fakesink` ; aucun son physique
n'est certifié. Le [banc desktop](validation/render-shared/host-pipeline.json)
valide 300 clics dans les textures aux trois résolutions, jusqu'à 3840×2160.
Les quatre essais [ABBA](validation/render-shared/abba-analysis.json) passent,
avec 144 clics natifs supplémentaires. Ils ne montrent aucun gain du trajet CPU
historique : capture moyenne +1,97 %, moyenne des p95 par essai +8,67 %.

L'[environnement](validation/render-shared/native-environment.json) autorise
`socketpair` et l'envoi initial `SCM_RIGHTS`, mais refuse `SO_SNDTIMEO`,
`SO_RCVBUF` et l'écriture de payload via `send` avec EPERM. La troncature des FD
et leur fermeture sont vérifiées ; le roundtrip complet et le smoke du canal
privé restent bloqués par ces restrictions. Le transport stdout compatible est
réellement utilisé. Aucun render node DRM n'est exposé : le trajet GBM/DMA-BUF
interprocessus et l'accélération NVIDIA restent à valider dans une session
graphique disposant des périphériques. La limite est conservée dans le rapport.

La reconstruction du patch natif passe : dix archives authentifiées et 2341
fichiers, avec reproduction byte-for-byte. Le smoke desktop attend désormais
la présentation asynchrone effective avant de contrôler ses deux images ; les
deux clics DOM et les cinq vues passent. Les exécutables sont installés aux
chemins habituels ; fermer l'ancienne instance puis `./target/debug/genez`
utilise ce lot.

## Historique — Chargements et suppression des profils

Le lanceur remplace désormais le contenu de **tous ses parcours en cours** par un seul spinner et son statut, centrés ensemble dans le corps réservé : lecture initiale, création, déverrouillage, enregistrement, protection, démarrage et suppression. Le statut reste hors des contrôles désactivés, les actions gardent leur place et les commandes natives de fenêtre restent accessibles. Créer ou déverrouiller revient à la sélection sans lancer le navigateur automatiquement.

L’option **Supprimer ce profil…**, en bas des paramètres partagés du lanceur et du panneau intégré, ouvre une confirmation dans la même surface. Elle nomme le profil enregistré et son éventuel successeur par défaut ; la cible reste son identifiant, même si le formulaire a été modifié. Le focus initial va à **Annuler**. Annuler, Retour ou Échap conservent le brouillon. Les profils verrouillés, actifs ou seuls restants sont refusés ; le worker et le stockage revalident ces règles et les verrous d’utilisation.

La suppression retire le document du catalogue XGEN avant les sessions, sans rechiffrer les autres documents. Une erreur après remplacement atomique est vérifiée par relecture authentifiée exacte. Après commit, la clé est retirée même si le nettoyage échoue ; ce cas retourne le catalogue effectivement sauvegardé et un avertissement explicite. Aucun lien symbolique n’est suivi et l’inode du verrou d’utilisation reste en place.

**184 tests desktop et 105 tests de stockage passent**, sans échec ; six tests ou bancs restent explicitement ignorés. Les vrais boutons, le focus, les annulations et les loaders sont vérifiés en 340×560, 363×684, 480×520 et 660×760 ; la confirmation intégrée l’est aussi en 320×520 et 540×620. Les tests de suppression utilisent exclusivement des répertoires temporaires et couvrent concurrence, profils protégés, conservation des autres sessions et erreurs avant/après commit. [Création en cours](validation/profile-actions/launcher-creating-363x684.png) · [Déverrouillage en cours](validation/profile-actions/launcher-unlocking-363x684.png) · [Confirmation](validation/profile-actions/launcher-delete-363x684.png) · [Panneau compact](validation/profile-actions/profile-panel-delete-320x520.png).

Le desktop optimisé est installé dans `target/debug/genez`, sans recompilation du moteur Servo. Les smokes passent avant et après nettoyage : cinq vues, deux images réelles et deux clics DOM, en rendu logiciel et sortie audio simulée. Le nettoyage libère **1,44 Gio** et ramène le projet à **1,43 Gio**. Les commandes, empreintes et limites figurent dans le [rapport](validation/profile-actions.json). Les captures emploient les composants egui réels avec des profils de test ; elles ne remplacent pas une session interactive du bureau Ubuntu. Fermer complètement l’ancienne instance puis lancer `./target/debug/genez` utilise cette version sans recompiler.

## Historique — Lanceur compact et schéma

Le lanceur passe de **660×760 à 363×684 points**, soit **−45 % de largeur et −10 % de hauteur**, avec un minimum de 340×560. Les marges et les textes s’adaptent ; les actions restent accessibles, les commandes de fenêtre conservent leurs cibles de 44 points et le chargement reste centré à la place des profils. [Sélection](validation/launcher-compact/launcher-profiles-363x684.png) · [Chargement](validation/launcher-compact/launcher-opening-363x684.png).

Le schéma présente des points de **16 points de diamètre**, chacun sur une surface visible de 32 points, avec des cibles de **44 à 52 points sans chevauchement**. Les liaisons sont plus lisibles ; survol, appui, focus et sélection disposent d’un retour visuel, avec une animation finie de 140 ms respectant la réduction des animations. Le groupe grille, statut et aide clavier est centré dans son corps réservé, indépendamment du nombre de points sélectionnés. L’aide réserve sa hauteur pendant l’ouverture et la fermeture. [Déverrouillage](validation/launcher-compact/launcher-locked-363x684-ready.png) · [Taille minimale](validation/launcher-compact/launcher-locked-340x560.png) · [Création du schéma](validation/launcher-compact/launcher-pattern-creation-340x560.png).

**175 tests desktop passent**, dont les 26 tests du lanceur ; trois bancs restent ignorés. Les parcours souris/clavier, confirmations, annulations, textes longs, vrais boutons, huit bords de redimensionnement et commandes natives sont vérifiés en 340×560, 363×684, 480×520 et 660×760. L’ancienne hauteur de 520 est une régression de rendu direct ; le minimum natif est 560. Les centres historiques et les deux versions d’interprétation des schémas sont conservés. Le formatage et la compilation optimisée passent. Le desktop est installé dans `target/debug/genez` ; les résultats et empreintes figurent dans le [rapport](validation/launcher-compact.json). Les captures utilisent les composants egui réels et des profils de test locaux ; elles ne remplacent pas une session interactive du bureau Ubuntu.

Les smokes du binaire installé passent avant et après nettoyage : cinq vues et deux clics DOM confirmés, en rendu logiciel et sortie audio simulée. Le moteur Servo n’a pas été recompilé. Le nettoyage conserve les exécutables et libère **1,40 Gio**, de **2,83 à 1,43 Gio**. Fermer complètement l’ancienne instance puis lancer `./target/debug/genez` utilise cette version sans recompiler.

## Historique — Streaming adaptatif natif

Le [rapport du lot](validation/mse.json) identifie les exécutables, la bibliothèque native, les commandes et les limites de validation. Le moteur fournit désormais `MediaSource`, `SourceBuffer` et `SourceBufferList`, raccordés à `HTMLMediaElement` par URL d'objet ou `srcObject`. L'exposition dépend du profil Standard, de JavaScript et de la bibliothèque MSE vérifiée. Les segments restent fournis par les API réseau du document ; aucune URL de flux n'est extraite de YouTube ni transmise à GStreamer.

Le [test complet du navigateur](validation/mse/native.json) passe sur le moteur installé : pistes VP8 et Opus séparées, fragments de **701 octets** dans des vues typées décalées, événements ordonnés, **six images vidéo distinctes**, double `play()` sans interruption, seek à 3 secondes puis fin réelle à **5 secondes**, `ended=true`, `paused=true`, suppression effective des plages, annulation, révocation et détachement. Il passe aussi après nettoyage. La [preuve du pipeline](validation/mse/pipeline.json) constate du PCM non nul à 48 kHz, 30 images différentes, l'horloge commune et un seek suivi d'EOS natif. Ces sorties utilisent explicitement `fakesink` et ne prouvent pas l'audibilité physique.

Les [neuf cas API/CSP](validation/mse/lifecycle.json) passent : ajouts vides, buffers transférés/détachés conformes à WebIDL, quota de 8 Mio, URL Blob UTF-8, révocation, fermeture et CSP `media-src`. Les [cycles de lecture](validation/mse/playback-lifecycle.json) valident l'annulation suivie immédiatement d'un append et le rattachement du même MediaSource, avec durée redevenue `NaN` et plages de seek vidées. Les [six régressions C](validation/mse/native-c.json) passent, dont la course d'annulation répétée 20 fois et les offsets signés. Chaque rapport conserve sa révision testée ; les derniers ajustements concernent uniquement la position terminale MSE.

Les correctifs suppriment plusieurs blocages réels : verrou conservé en attendant la seconde piste, suppression de plages sans effet, réinitialisation perdant le nouvel append, disponibilité calculée sur les samples poussés en avance et `play()` répétitif provoquant une pause. Les ressources codées, les files et les copies sont bornées ; le worker de lecture conserve les opérations de périphérique. Les sources GStreamer MSE 1.28.2, leur licence LGPL, leurs empreintes et le patch reproductible restent dans [native-mse](../engines/genez-servo/media-backend/native-mse/).

Les régressions [audio/Web Audio](validation/mse/progressive-audio.json), [vidéo progressive](validation/mse/progressive-video.json) et [standards DOM/modules/CSS](validation/mse/standards.json) passent. Les 50 contrôles texte passent également sur la révision précédant les derniers changements d'état média ; les fichiers de texte/layout sont inchangés. Le patch Servo se reconstruit octet par octet depuis neuf archives authentifiées, soit **2 206 fichiers**.

Le moteur optimisé installé dans `.tooling/servo-target/debug/genez-servo` porte le SHA-256 `33d840242582b5a77f146c2137444fc04dcc922e95795c41f88bc811f2e54615`. Le desktop et la CLI sont conservés. Les smokes desktop avant et après nettoyage confirment cinq vues et deux clics DOM. **4,40 Gio** d'intermédiaires ont été supprimés : le projet revient de **5,83 à 1,43 Gio**, en conservant les exécutables et bibliothèques. Fermer complètement Genez puis lancer `./target/debug/genez` utilise le moteur installé sans recompiler.

**YouTube en ligne reste non validé.** Le [probe natif](validation/mse/youtube.json) reçoit une page d'erreur `CONNECT`, avant tout lecteur ou vidéo. Les [sondes réseau](validation/mse/network.json) constatent une résolution DNS temporairement impossible dans cet environnement d'exécution, y compris avec un connecteur Rust indépendant. Le succès d'une commande curl séparée ne démontre pas la connectivité du worker. Aucun fonctionnement complet de YouTube, son physique ou GPU physique n'est revendiqué. Les URL MSE entre documents, DedicatedWorker MSE, `changeType`, EME/DRM et la conformité MSE intégrale restent à compléter.

## Historique — Chargement du profil et symbole du header

Le [rapport du lanceur](validation/launcher-loading.json) conserve les captures et les exécutables de ce lot. Après **Démarrer**, la liste de profils laisse place au loader et à son texte, centrés ensemble horizontalement et verticalement dans son viewport. La zone garde sa hauteur, sans défilement hérité ni déplacement des boutons. Le statut conserve son contraste pendant que les actions de profil sont désactivées ; les commandes de fenêtre restent accessibles. [Fenêtre normale](validation/launcher-loading/launcher-opening-660x760.png) · [Fenêtre compacte](validation/launcher-loading/launcher-opening-480x520.png).

Le header utilise désormais le symbole du logo récent de l'Accueil, sans le texte GENEZ. Le cadrage reprend le même PNG maître inchangé, avec les proportions et cibles existantes. Le filtrage aux pixels physiques et un cache séparé de quatre tailles évitent les réductions répétées. [Header du binaire installé](validation/launcher-loading/home-installed-900x620.png). Les cinq tests existants de marque couvrent la source, les marges, les densités 1/1,25/2 et la réutilisation des textures.

**170 tests desktop passent**, trois bancs restent ignorés ; le formatage et la compilation optimisée passent. Le desktop est installé dans `target/debug/genez`, SHA-256 `553c5e656376a99b930ef2ca9b586cf6ba27149f6e4ce7747982e6fbf40323f0`. Servo et la CLI sont conservés. Les smokes avant et après nettoyage passent avec cinq vues et deux clics DOM. Le nettoyage libère **1,41 Gio**, de **2,82 à 1,41 Gio**. Fermer l'ancienne instance puis lancer `./target/debug/genez` utilise cette version sans recompiler.

Les captures utilisent les composants egui réels et des profils de test locaux ; elles ne constituent pas une session interactive du bureau Ubuntu. Les smokes utilisent le rendu logiciel et une sortie audio simulée.

## Historique — Champs Web et métriques de texte

Le [rapport du moteur natif](validation/text-controls.json) conserve la reproduction, les empreintes et les contrôles avant/après. Le textarea Google moderne déclarait une police de 16 px et un interligne de 22 px. Servo calculait sa hauteur avec `rows × em` : avec son padding et sa bordure, le champ mesurait **38 px au lieu de 44 px** et coupait le bas des lettres. Les lignes utilisent maintenant `lh`, avec les métriques réelles de police pour `normal`. L'éditeur et le placeholder d'un textarea ne reçoivent plus le minimum de hauteur réservé aux inputs mono-lignes. Les modifications et suppressions de `rows`/`cols` invalident localement les indications de taille ; les dimensions CSS restent prioritaires. Ces corrections se trouvent dans Servo/Stylo, sans adaptation injectée dans Google.

**50 contrôles natifs passent**, contre 34 échecs sur l'ancien moteur avec exactement le même test. Ils vérifient les glyphes après saisie native, les hauteurs, les colonnes modifiées en JavaScript, trois familles de polices, les unités `lh`/`rlh` et l'identité des pixels RAW/différentiels. [Avant](validation/text-controls/before.png) · [Après installation](validation/text-controls/after-installed/controls.png). Les exemples qui imposent volontairement une hauteur CSS insuffisante conservent la même découpe que leur référence. Les formulaires et le smoke modules/DOM/CSS passent. Les six [scénarios d'animation](validation/text-controls/animations.json) passent aussi, avec **72 clics natifs**, redimensionnement et changement de document ; cette vérification de non-régression ne mesure pas un gain de vitesse. Les API absentes restent déclarées.

Le moteur optimisé est installé dans `.tooling/servo-target/debug/genez-servo`, SHA-256 `0b8775527e8e6803bc7effcd88926132c75fb6eefa1772d58c544c866b841c8a`. Le desktop et la CLI sont conservés. Le patch natif se reconstruit octet par octet depuis neuf archives Cargo authentifiées, soit 2 200 fichiers. Les 50 contrôles et le smoke desktop passent encore après nettoyage ; **3,67 Gio** sont libérés, de **5,08 à 1,41 Gio**. Fermer entièrement l'ancienne instance puis lancer `./target/debug/genez` charge ce moteur sans recompiler.

Les tests utilisent le vrai moteur en rendu logiciel llvmpipe et une sortie audio simulée. La reproduction locale du champ et le rejeu séparé d'un document Google capturé ne constituent pas une validation de toutes les pages Internet, d'un GPU physique ou d'un classement de performances.

## Historique — Logo net, profils alignés et Accueil

Le [rapport d'affinage](validation/launcher-polish.json) consigne l'actif nettoyé, les vérifications et les exécutables. Le logo complet remplace le texte « genez » de l'Accueil et reste présent au démarrage. Le manifeste de nettoyage a été retiré avec cette ancienne variante. Le rendu filtre les couleurs en lumière linéaire avec alpha prémultiplié, à la taille physique exacte d'affichage, puis réutilise un cache local de quatre textures. Les contours sont alignés sur les pixels ; le symbole du chrome conserve ses mipmaps existantes. La taille du logo s'adapte à la hauteur disponible sur l'Accueil.

Les noms et statuts des profils sont centrés comme un seul bloc mesuré, entre des réserves fixes pour le symbole et la coche. Les noms longs utilisent une ellipse avec nom complet en infobulle et libellé accessible. La barre de défilement dispose d'un espace séparé. Un clic précédé d'un mouvement dans la même frame ne fait plus glisser la liste : le lanceur conserve le défilement par molette, pavé tactile et barre, en supprimant son défilement par glissement. **« Démarrer »** est intégré au binaire pour les profils déverrouillés.

[Lanceur à deux profils](validation/launcher-polish/launcher-profiles-660x760.png) · [Liste compacte défilée](validation/launcher-polish/launcher-profiles-480x520.png) · [Accueil du binaire installé](validation/launcher-polish/home-installed-1519x902.png) · [Accueil minimum 900×620](validation/launcher-polish/home-installed-900x620.png). Les dix-huit captures utilisent les formes, polices et textures egui de production ; les catalogues de profils sont des fixtures locales. Elles ne constituent pas une session graphique interactive d'Ubuntu.

**170 tests desktop passent**, trois bancs restent ignorés. Ils couvrent notamment la densité 100/125/200 %, le cache et les pixels physiques du logo, les contours sans contamination du fond transparent, ainsi que les textes et clics de sélection dans deux tailles de fenêtre. Le formatage et la compilation optimisée passent. Le desktop est installé dans `target/debug/genez`, SHA-256 `e3c66d64b20598710be23112fd7e7c6014107a4ca8bfb2206035f5fac086384a`. Les smokes Servo passent avant et après nettoyage, avec cinq vues et deux clics DOM, en rendu logiciel et sortie audio simulée. Les exécutables Servo et CLI sont inchangés. Le nettoyage libère **1,41 Gio**, de **2,81 à 1,40 Gio**. Fermer l'ancienne instance puis lancer `./target/debug/genez` utilise ce lot.

## Historique — Lanceur arrondi et parcours de profils

Le [rapport du lanceur](validation/startup-profiles.json) documente la fenêtre sans barre système, ses **coins transparents de 18 points**, sa bordure discrète et le retour à une surface rectangulaire lorsqu'elle est agrandie. La composition verticale **symbole + GENEZ** provenait de la partie droite de la plaquette fournie. Cette variante et son manifeste ont été retirés depuis. Le décodage est partagé et la texture n'est téléversée qu'à sa première utilisation visible.

La sélection conserve **« Bonjour »** et distingue les profils prêts à ouvrir, protégés et par défaut. Création, paramètres et déverrouillage disposent chacun d'un écran ciblé. Déverrouiller revient au choix du profil ; **Lancer Genez** reste une action explicite. Retour annule le brouillon et efface les saisies sensibles. Le schéma se configure en deux étapes avec la grille entière, sa progression et ses actions fixes visibles dès **480×520**. Les réglages réservent un espace à leur barre de défilement. Le stockage XGEN et l'interprétation des anciens schémas restent inchangés.

[Sélection](validation/startup-profiles/launcher-660x760.png) · [Déverrouillage compact](validation/startup-profiles/launcher-locked-480x520.png) · [Création](validation/startup-profiles/launcher-create-660x760.png) · [Paramètres](validation/startup-profiles/launcher-settings-660x760.png) · [Schéma compact](validation/startup-profiles/launcher-pattern-creation-480x520.png). Les quatorze captures utilisent les composants egui de production et des profils de test. Les pixels des coins, commandes natives, déplacements, huit bords de redimensionnement, parcours clavier/pointeur et actions de 44/52 points sont vérifiés. Ces preuves hors écran ne constituent pas une session interactive du compositeur Ubuntu.

**167 tests desktop passent**, trois bancs restent ignorés. Clippy sur tous les targets avec `-D warnings`, le formatage et la compilation optimisée passent. Le desktop est installé dans `target/debug/genez`, SHA-256 `61a3d6d7932e8fd906e98f9110dc67942b4e94289783671edb5490662c4eb35b`. Les smokes Servo avant et après nettoyage vérifient cinq vues et deux clics DOM ; ils utilisent le rendu logiciel et une sortie audio simulée. Les exécutables CLI et Servo restent identiques. Le nettoyage libère **1,65 Gio**, ramenant le projet de **3,05 à 1,40 Gio**. Fermer l'ancienne instance puis lancer `./target/debug/genez` utilise ce lot.

## Historique — Cœur de rendu différentiel

Le [rapport de rendu](validation/render-delta.json) conserve les commandes, empreintes et limites des mesures. Le chemin natif transmet les régions RGBA changées, recycle ses tampons et fournit au desktop les dommages liés à l'allocation exacte de son image précédente. Les bases périmées, changements de page et images denses utilisent un transfert complet. La vraie 4K et le portrait respectent toujours le plafond RGBA de 32 Mio.

**355 tests Rust passent** : 51 applicatifs, 98 infrastructure, 163 desktop, 42 adaptateur natif et un test GL vérifiant pixels et réutilisation de l'allocation. Les six contrôles explicitement ignorés restent déclarés ; les bancs de préparation CPU et du trajet réel sont exécutés séparément. Clippy sur les trois packages hôtes, tous targets avec `-D warnings`, passe. Les six scénarios d'animations disponibles vérifient 72 clics ; le trajet réel vérifie 144 clics dans les pixels de texture. La reconstruction delta correspond pixel par pixel au RAW dans dix cas, avant et après installation/nettoyage. Le smoke modules/DOM/CSS/PNG et le smoke desktop passent aussi.

Sur le même hôte optimisé avec ancien worker RAW ou nouveau worker delta, la scène 4K passe de **35,56–35,87 à 53,64–54,66 changements de texture/s** ; le clic jusqu'aux pixels de texture passe de **76,13–79,48 à 45,42–47,88 ms** en médiane. Le banc direct 1080p à cible 120 Hz passe de **60,14 à 118,41–119,74 changements visuels/s**. Ces expériences utilisent llvmpipe ; le GPU physique, le moniteur, Internet et un classement de marché ne sont pas validés. Le readback reste synchrone et la Web Animations API de Servo reste incomplète. Les [mesures détaillées](performance.md) distinguent les coûts Python et ceux du desktop Rust.

Les trois exécutables optimisés sont installés aux chemins habituels. Le nettoyage libère **5,26 Gio**, de **6,66 à 1,40 Gio** ; les sections ELF allouées restent identiques après strip. Les smokes des exécutables conservés passent après nettoyage. Fermer entièrement Genez puis lancer `./target/debug/genez` utilise ce lot.

## Historique — schéma visible et parcours de déverrouillage

Le [rapport du schéma](validation/pattern-ui.json) décrit la saisie native refondue : nœuds sélectionnés, dernier point distinct, liaisons avec indication du sens et segment vers le pointeur. Le tracé reste visible après le relâchement, jusqu’à sa validation, son effacement ou le départ de cette saisie. La création suit deux étapes explicites ; les actions restent fixes pendant le défilement. Le déverrouillage affiche la grille entière et son statut dès l’ouverture, y compris dans le lanceur **480×520**, sans défilement préalable. Les cibles des points restent à **44 points minimum**. [Déverrouillage compact](validation/pattern-ui/unlock-ready-480x520.png) · [Création après tracé](validation/pattern-ui/setup-ready-480x520.png) · [Confirmation](validation/pattern-ui/setup-confirmation-480x520.png).

Les anciens profils conservent leur interprétation historique ; les nouveaux schémas utilisent une reconnaissance normalisée par le pas de grille. Le champ `pattern_input`, authentifié dans le catalogue et cohérent avec le document chiffré, permet ce choix avant le déverrouillage. Un champ absent reste historique. Il n’y a ni changement du chiffrement XGEN ou de sa dérivation de clé, ni deuxième tentative automatique. Les tests vérifient de vrais anciens documents sans ce champ, l’absence de réécriture à la lecture, le changement explicite de schéma et le refus des métadonnées incohérentes. Le [guide XGEN](implementation/xgen-local-storage.md) précise ce contrat.

La saisie est effacée lors du changement de profil, de la validation, de l’annulation, de la fermeture et du passage de Profils à Affichage. Ses formes ne sont pas conservées dans les snapshots de fermeture ; le shell vérifie la sensibilité avant et après le rendu pour couvrir une validation dans la même frame. Les sélections ne sont pas mémorisées dans les caches d’animation. Le survol utilise au plus 120 ms, avec désactivation en mouvement réduit ou mode performance. Le tracé visible peut être capturé à l’écran ; aucune protection contre cette capture n’est revendiquée.

**294 tests ciblés passent** : 48 applicatifs, 90 infrastructure et 156 desktop. Six contrôles ou bancs restent explicitement ignorés. Clippy sur ces trois packages avec `--all-targets --no-deps -- -D warnings`, les actifs et la compilation optimisée passent. Les tests exercent les gestes réels, les deux étapes, le clavier, les modes de saisie, la stabilité de la grille, les glyphes complets du statut et les pixels des exports compacts. Les captures emploient les composants de production et des profils de test locaux ; elles ne représentent pas une session graphique interactive.

Le desktop est installé dans `target/debug/genez`, SHA-256 `c19e5eff898271886f59e72349afb5b6d11e97ddf942cbcccef69f33209b3698`. Les smokes installés interne et Servo passent, puis le smoke Servo passe encore après nettoyage ; cinq vues et deux clics DOM sont confirmés avec Servo, en rendu logiciel et sortie audio simulée. Les exécutables CLI et Servo sont inchangés. Le nettoyage libère **2,08 Gio**, conserve les exécutables et ramène le workspace à **1,40 Gio**. Fermer l’ancienne instance puis lancer `./target/debug/genez` utilise ce lot.

## Historique — Visibilité des panneaux et déplacement du header

Le [rapport du correctif](validation/panel-header.json) documente les deux défauts. Le fond de verre pouvait passer devant le contenu après une fermeture puis une réouverture : plusieurs appels `move_to_top` conservaient l’ordre relatif antérieur des couches egui. La zone de fermeture se place maintenant entre la page et les outils ; le contenu et son snapshot sortant sont explicitement au-dessus du fond de navigation. Le test reproduit le défaut sans cette relation de couches, puis vérifie l’ordre réel des formes peintes, les pixels lisibles et les clics dans huit configurations de taille, mouvement et performance. [Capture standard](validation/panel-header/panel-reopened-1519x902.png) · [Capture compacte](validation/panel-header/panel-reopened-1024x620.png).

Le header principal utilisait encore un widget de déplacement couvrant toute la bande d’onglets et attendant `drag_started`. Un relâchement absorbé par le gestionnaire de fenêtres pouvait conserver cet état et empêcher le glissement suivant. Le lanceur et la fenêtre principale utilisent désormais le même contrôleur : appui primaire courant dans les seules zones libres, sans capture persistante d’egui. Les tests couvrent les gestes répétés avec ou sans relâchement reçu, les interruptions, le premier clic sur une commande ensuite, le double-clic et la priorité des bords de redimensionnement. Onglets et boutons restent exclus de la zone déplaçable.

**144 tests desktop passent**, trois bancs restent ignorés. Clippy desktop avec `--all-targets --no-deps -- -D warnings`, les actifs et la compilation optimisée passent. Les smokes du binaire installé réussissent avec le moteur interne et Servo ; le smoke Servo passe encore après nettoyage. Le desktop installé porte le SHA-256 `5394305849b18b8234739e4c722e5b06101537c881bc623af3ebd911d101257e`. Servo et la CLI sont inchangés. Le nettoyage libère **2,04 Gio** et conserve les exécutables, pour un workspace de **1,39 Gio**. Fermer l’ancienne instance et relancer `./target/debug/genez` suffit.

Les captures représentent le vrai shell egui et des profils de test locaux. Les gestes natifs sont vérifiés par événements et commandes émises, sans revendiquer une session interactive du gestionnaire Ubuntu. Le smoke Servo utilise le rendu logiciel et une sortie audio simulée.

## XGEN et rail joint — lot validé précédent

Le [rapport XGEN et interface](validation/xgen-native.json) conserve les résultats du lot de stockage et de navigation, distincts du [correctif de présentation actuel](validation/panel-header.json). Le stockage normal du catalogue, des profils, des sessions restaurables et de l’apparence utilise désormais des enveloppes authentifiées **XGEN/XGF3**. La palette est écrite dans `appearance.xgen` ; les anciens JSON ne servent qu’à la migration, avec relecture authentifiée avant retrait. Une enveloppe corrompue ne déclenche aucun repli vers le JSON. Le [guide du stockage local](implementation/xgen-local-storage.md) décrit les clés, les limites et la protection facultative des profils par schéma 4×4 : au moins six points distincts, dérivations entre transitions et Argon2id. La clé d’installation est un fichier privé en 0600, **pas un trousseau système** ; ce lot ne remplace pas le TLS des sites.

Le rail reste interactif sur **56 points** et partage maintenant une surface continue avec son module : **x=0 à 440**, dont **384 points de contenu à partir de x=56**, bornés par la fenêtre. Le viewport du site reste inchangé. Le module **Porte-clef**, sous Portefeuille, annonce explicitement l’absence de stockage ou d’import de clés et d’identifiants de sites. Les glyphes de la bande d’onglets et son logo sont réduits de 10 %, sans réduire les cibles de commande ni les icônes du rail.

**Le lot XGEN/UI précédent a passé 282 tests** : 47 applicatifs, 14 CLI/workers, 134 desktop et 87 infrastructure. Le total réunit les derniers résultats réussis de chaque package ; il ne compte pas les tests explicitement ignorés. Clippy final et compilation optimisée passent. Les tests couvrent notamment les contextes et altérations des enveloppes, la perte ou le changement de clé, les migrations interrompues ou divergentes, les profils verrouillés, les saisies masquées et l’apparence chiffrée sur des chemins temporaires isolés. Aucun audit cryptographique indépendant n’est revendiqué.

Les smokes des exécutables installés passent : cinq vues internes, cinq vues Servo, deux images réelles présentées en **1264×772** et deux clics DOM confirmés. Le moteur Servo conserve son empreinte antérieure. Les exports du shell comparent **21 827 604 pixels visibles de page**, identiques aux sources Servo hors emprise peinte des panneaux ; aucune image de site n’est redimensionnée ou recolorée. [Provenance des exports](validation/xgen-native/capture-source.json) · [Provenance des pages Servo](validation/xgen-native/servo-page-provenance.json).

Six captures du lot précédent sont conservées : [sélecteur](validation/xgen-native/launcher.png), [profil verrouillé et schéma après défilement](validation/xgen-native/launcher-locked.png), [profils intégrés](validation/xgen-native/profiles.png), [Favoris et rail joint](validation/xgen-native/favorites.png), [Porte-clef](validation/xgen-native/keyring.png) et [Analyse](validation/xgen-native/analysis.png). Les profils sont des fixtures locales d’interface ; les captures de navigation reprennent la page locale embarquée. Ces exports CPU ne constituent ni un accès Internet vérifié, ni une session graphique interactive, ni une preuve de GPU physique ou d’audibilité.

Le desktop validé de ce lot porte le SHA-256 `228d4e3fd65fb89ab581b5647aa39c01358b2a00b3f261fb568f6423aa08837b`. Le nettoyage passe de **3,51 à 1,39 Gio** et conserve les trois exécutables ; le smoke Servo passe encore ensuite. Les journaux réussis sont archivés sous `.tooling/validation/xgen-*`.

Les correctifs de visibilité et de déplacement sont maintenant validés dans le lot courant ci-dessus ; les empreintes et captures de cette section identifient le candidat XGEN/UI précédent.

## Historique — Lanceur sans barre système

Le [rapport du lanceur](validation/startup-frameless.json) documente le démarrage et le retour au sélecteur après une relance de profil. La fenêtre reste sans décorations système, avec commandes intégrées de 44 points, déplacement et redimensionnement natifs. Le titre devient **« Bonjour »**, avec une marque **Genez** secondaire ; le logo existant et la palette Graphite sont conservés. Le retour au sélecteur quitte aussi le plein écran et l’état maximisé. La référence `~/Downloads/rendy.png` est introuvable : la reproduction de son thème attend cette image et n’est pas revendiquée.

**118 tests desktop passent**, trois bancs restent ignorés. Les tests de commandes et de hit-testing couvrent les huit directions de redimensionnement, le premier clic après relâchement ou interruption sans bouton-up, l’absence de lancement accidentel, les contrôles utilisables pendant le chargement et les tailles 480×520 / 660×760, avec vérification de l’en-tête jusqu’à 200 % de densité. Les actions du profil restent fixes et accessibles. [Capture standard](validation/startup-frameless/launcher.png) · [Capture compacte](validation/startup-frameless/launcher-small.png). Ces exports utilisent une fixture locale et ne remplacent pas une vérification interactive du gestionnaire de fenêtres Ubuntu.

La compilation optimisée et le smoke interne installé passent : cinq vues rendues. Le binaire `target/debug/genez` porte le SHA-256 `d51eee361749a4e2ee5eea624f5312fcbe3125633ae8f3a8115d8111bb6d9801`. Servo et la CLI sont inchangés. Les actifs embarqués et leur provenance sont vérifiés ; le nettoyage ramène le workspace à **1,39 Gio** et conserve les empreintes des trois exécutables. Aucun nouveau test Servo, GPU, audio ou réseau n’est revendiqué. Fermer l’ancienne instance puis lancer `./target/debug/genez` utilise ce lot sans recompilation.

## Historique — Modules de navigation, barre compacte et couleurs

Le [rapport du lot](validation/navigation-modules.json) identifie le binaire installé et les vérifications. Le rail reste à **56 points**, sans extension de libellés. Chaque outil ouvre son contenu dans **un seul module gauche de 384 points maximum**, superposé à la page : même bouton pour fermer, autre bouton pour remplacer, chevron pour rouvrir le dernier module. Accueil conserve son onglet dédié ; les raccourcis, l’accueil, la barre et les actions du menu rejoignent les mêmes modules. Le menu principal et la confidentialité de l’URL gardent leurs popovers à droite.

La barre de navigation passe de **60 à 40 points**, l’adresse et ses commandes à **32**. La bande d’onglets reste à 48 : le viewport commence à **88 points**, sans perdre de largeur à l’ouverture d’un outil. Le cadenas est redessiné à 18 points. Les cibles du rail et des panneaux restent à 44. Le flou de verre est réel sur les pages possédant une frame : région réduite au pas de six points, au plus 96×240 pixels, trois passes séparables et cache plafonné à 15 mises à jour/s lorsqu’une nouvelle image arrive. Aucun readback GPU ou capture Servo supplémentaire n’est ajouté. Le mode performance retire flou/ombres et libère le cache ; l’absence de frame utilise une teinte native. Les pixels d’un ancien site ne sont pas conservés pour ce repli.

**Profils et paramètres → Affichage** expose **26 couleurs** avec sélecteur RGB, HEX précis, aperçu, Annuler/Réinitialiser/Appliquer et actions fixes pendant le défilement. « Navigation sélectionnée » règle le fond du module actif ; « Contrôle pressé » règle l’appui. La palette est commune aux profils, distincte de l’identité et de la sécurité. Chargement explicite au démarrage, sauvegarde asynchrone avec confirmation réelle dans `genez/appearance.json` sous le répertoire de configuration ; fichier Unix privé, limité à 32 Kio et remplacé atomiquement. La fermeture attend au plus une seconde une sauvegarde en cours. Les tests utilisent uniquement des chemins temporaires ; les préférences réelles de l’utilisateur n’ont pas été écrasées.

**126 tests ciblés passent**, dont **112 desktop et 14 CLI/workers**. Clippy desktop avec `--all-targets --no-deps -- -D warnings` et la compilation optimisée passent. Les 11 intégrations navigateur natives et trois bancs explicitement ignorés restent exclus ; aucune nouvelle exécution de la suite complète hôte/moteur ou des mesures de performance n’est revendiquée. Les tests vérifient les actions de chaque module sans modifier onglets, session, frame, identité, viewport ou uploads du site ; le retour des entrées dès la frame suivant la fermeture ; les vrais contrôles HEX/annulation/application ; le stockage sur disque ; les actions fixes en petite fenêtre ; l’analyse virtualisée de 2 000 événements et le cache du flou.

Les 24 exports de quatre tailles emploient de nouvelles images Servo aux dimensions exactes du viewport compact. **18 499 002 pixels de page visibles restent identiques** hors de l’empreinte peinte des panneaux ; la capture de palette personnalisée compare **869 282 pixels supplémentaires**, soit **19 368 284 pixels**. Les sources proviennent du HTML local embarqué, sans accès Internet, redimensionnement ni recoloration. [Provenance](validation/navigation-modules/servo-page-provenance.json) · [Comparaison](validation/navigation-modules/pixel-comparison.json) · [Palette personnalisée](validation/navigation-modules/custom-theme-source.json).

Captures : [navigation](validation/navigation-modules/navigation.png), [Favoris et verre](validation/navigation-modules/favorites.png), [Analyse](validation/navigation-modules/analysis.png), [couleurs personnalisées](validation/navigation-modules/custom-theme.png), [profils en petite fenêtre](validation/navigation-modules/profiles.png), [accueil installé](validation/navigation-modules/home.png). La capture des profils utilise une fixture d’interface et l’accueil, pas un site observé. Ces exports CPU ne remplacent pas une session graphique interactive.

Le desktop optimisé est installé dans `target/debug/genez`, SHA-256 `e43149951beadfb0d4a64dcf27237c1e331bba04823f864c0a95413fce1c693d`. Servo et la CLI restent inchangés. Les smokes installé interne et Servo passent : cinq vues chacun, deux clics DOM dans Servo, viewport **1264×772**. Rendu logiciel et sortie `fakesink` n’établissent aucune performance de GPU physique ni audibilité réelle. Après nettoyage, le workspace revient à environ **1,39 Gio**, les trois empreintes sont conservées et le smoke Servo passe encore. Fermer l’ancienne instance puis lancer `./target/debug/genez` utilise ce lot sans nouvelle compilation.

## Historique — Nouveau logo SVG

Ce lot utilisait le SVG d’origine déplacé depuis `logo/logo.svg` sans changer un octet. Sa source et ses variantes ont depuis été remplacées. Les grandes marges du viewBox sont remplacées, dans les seules variantes préparées, par un cadrage carré autour du dessin entier : marge transparente de 6 % pour la texture de 256×256, 8 % pour l’icône native de 128×128. Les tracés et couleurs restent ceux du SVG fourni.

La barre supérieure conserve sa boîte de 34 points et sa cible de 44 ; le sélecteur sa boîte de 44. Le logo est plus lisible sans changer les alignements. Les deux PNG embarqués totalisent **51 208 octets**, contre 1 213 378 pour l’ancien PNG. Chaque variante est décodée une fois par processus et la texture est réutilisée avec mipmaps ; aucun parseur SVG, redimensionnement d’image au lancement ou nouvelle dépendance Rust n’est ajouté. Le script de préparation SVG reste un outil de maintenance hors ligne.

**105 tests ciblés passent**, dont 91 desktop, sans avertissement de compilation ; 11 intégrations Servo et trois bancs restent explicitement ignorés. Les contrôles existants de transparence, cadrage proportionnel, icône carrée et réemploi de texture sont adaptés aux nouvelles variantes. Compilation optimisée et smokes installé interne/Servo réussis : cinq vues chacun et deux clics DOM confirmés dans Servo. Le moteur Servo et la CLI restent inchangés. Le lot ne relance pas Clippy ni la suite complète hôte/moteur ; leurs preuves antérieures sont conservées ci-dessous.

[Capture du sélecteur](validation/vector-logo/launcher.png) · [Sélecteur compact](validation/vector-logo/launcher-small.png) · [Accueil installé](validation/vector-logo/home.png) · [Rapport détaillé](validation/vector-logo.json). Ces captures hors écran ne constituent pas une session graphique interactive. Le smoke utilise le rendu logiciel et une sortie audio simulée.

Le nouveau desktop est installé dans `target/debug/genez`, SHA-256 `59edfc505a61cba1740b306000cda905bb7a8673754d0289090723fe7bb2b25e`. Les intermédiaires ont été nettoyés : le workspace revient à environ **1,38 Gio**, et les empreintes des trois exécutables restent identiques après nettoyage. Le smoke Servo passe encore ensuite. Fermer l’ancienne instance puis lancer `./target/debug/genez` suffit.

## Historique — Design system UIX

Le [rapport du lot UIX](validation/uix-native-design.json) documente l’adaptation native des guides et de la vidéo du kit : palette Graphite, DM Sans pour le corps, Manrope pour les titres, actions capsules, cibles de 44 points, formulaires et surfaces arrondies cohérents. L’[analyse des références](design-system-reference.json) conserve les observations horodatées et une [planche de la vidéo](validation/uix-reference-video.png). Les actifs utiles et leurs licences sont autonomes dans `apps/genez-desktop/assets/design-system/` : **aucune dépendance de compilation ou d’exécution au dossier `uix/`**.

Le rail, l’adresse, les onglets, les profils, l’accueil, la sécurité, l’analyse et les panneaux partagent les mêmes primitives. Les feuilles entrent en 360 ms et sortent en 220 ms ; leur représentation sortante est purement décorative dès la frame suivant le geste de fermeture. Les commandes de la page redeviennent disponibles pendant ce fondu, sans fuite du clic de fermeture. Le focus initial annonce le contexte, Tab atteint la fermeture et Échap rend le focus au déclencheur. Les réglages de mouvement réduit et de performance préservent l’identité et la protection du profil ; ils vivent dans le contexte de la fenêtre, y compris lors d’un changement de profil, sans nouveau format de stockage.

**255 tests Rust hôte passent**, dont **91 desktop** ; Clippy avec `--all-targets --no-deps -- -D warnings` et la compilation optimisée passent. Les 17 tests explicitement ignorés restent exclus : 11 intégrations navigateur natives, quatre bancs et deux contrôles nécessitant une fixture d’encodage ou des polices natives. Les tests couvrent les géométries desktop aux densités 1×, 1,25× et 2×, les footers des profils en fenêtre courte, les interrupteurs au clavier, les confirmations temporaires, le contraste des textes sémantiques, les modes de présentation et le retour immédiat des entrées à la page. Aucun test unitaire du moteur Servo n’a été relancé pour ce lot exclusivement UI.

Les 16 exports du vrai shell utilisent quatre tailles de pages réellement produites par Servo : **11 514 922 pixels de page visibles sont strictement identiques** aux sources, hors emprise peinte des panneaux et de leur ombre. Aucune image de site n’est redimensionnée ni recolorée pour cette preuve. Les images proviennent de la page locale embarquée, avec JavaScript actif, sans accès Internet. [Provenance native](validation/uix-native/servo-page-provenance.json) · [Comparaison](validation/uix-native/pixel-comparison.json).

Captures du résultat : [sélecteur](validation/uix-native/launcher.png), [sélecteur compact](validation/uix-native/launcher-small.png), [profils intégrés](validation/uix-native/profiles.png), [accueil du binaire installé](validation/uix-native/home.png), [navigation](validation/uix-native/navigation.png), [menu](validation/uix-native/menu.png), [confidentialité](validation/uix-native/privacy.png) et [état d’erreur de test](validation/uix-native/error.png). Ce dernier est explicitement une fixture d’interface, pas un échec réseau observé. Ces exports CPU ne remplacent pas une session graphique interactive ni une qualification complète de lecteur d’écran. La galerie du kit a été lue et comparée aux captures livrées ; son exécution Chromium interactive est bloquée par le refus local des sockets (`EPERM`).

Le matériau flottant utilise le repli opaque du kit, avec une ombre courte par groupe et sans capture supplémentaire des pages pour un flou. Le mode performance retire ombres et ambiance ; le fond de l’accueil reste statique. Graphite est l’ambiance choisie pour Genez. Les autres ambiances et un port mobile ne font pas partie de ce lot : minimum desktop 900×620, sélecteur 480×520.

Le desktop optimisé est installé dans `target/debug/genez`, SHA-256 `6e0116d5e80fb447d8977f44289090bdbca407a62b35702549526d194d8f6586`. Servo n’a pas été reconstruit et conserve son SHA-256 `b3168432afcd8f82bf9ae578a9f793c5e1b79d64240bb0265bd345fd77558b8e`. Les smokes installé interne et Servo passent, avec cinq vues chacun, deux clics DOM confirmés dans Servo et viewport 1264×752. Les sorties audio sont simulées avec `fakesink` et le rendu est logiciel ; aucune validation de GPU physique ou d’écoute réelle n’en découle.

Après nettoyage, le workspace passe d’environ **3,03 à 1,39 Gio**, sans modifier les empreintes des trois exécutables. Le script de nettoyage prépare désormais les binaires dans une copie privée puis remplace leur entrée atomiquement, ce qui permet de conserver une instance en cours d’exécution. Le smoke Servo passe encore après nettoyage. Fermer l’ancienne instance puis lancer `./target/debug/genez` utilise la refonte sans recompiler.

## Historique — Profils, restauration et interface

Le [rapport du lot profils](validation/profiles-session-ui.json) identifie les exécutables installés et les contrôles de ce lot. **295 tests Rust passent** : 243 côté hôte, 52 côté moteur/média ; Clippy hôte passe avec `--all-targets --no-deps -- -D warnings`. Les 11 tests d’intégration navigateur/Servo et six bancs explicitement ignorés ne sont pas inclus dans ce total.

Le stockage est vérifié avec de vrais fichiers temporaires : création, sélection par défaut, profils séparés, verrou concurrent, refus d’une mutation de profil occupé, désactivation de restauration, corruption et sauvegarde finale. Les tests UI vérifient les vrais clics dans le [sélecteur](validation/profiles-launcher.png) en 480×520 et 660×760, la [vue intégrée](validation/profiles-integrated.png), le rail extensible et les fondus sans fuite de clics. Le [nouvel accueil](validation/profiles-home.png) est exporté par le binaire installé. Ces captures ne remplacent pas une validation interactive sur un bureau.

La [sonde d’identité native](validation/profile-identity.json) confirme User-Agent, langues, plateforme et CPU dans Window et Worker, avec les getters DNT/GPC natifs et readonly. Les trois sessions testées passent ; la comparaison des en-têtes HTTP réels reste non exécutée car l’environnement refuse le serveur local (`EPERM`). Les smokes des exécutables installés passent : cinq vues dans chaque moteur, deux clics DOM confirmés dans Servo. Le média automatisé utilise `fakesink`, sans revendiquer une écoute physique.

Les fichiers locaux des profils ne sont pas chiffrés. Seules les adresses HTTP(S) nettoyées et la sélection sont restaurées, à la demande ; aucun cookie, formulaire ni connexion de site n’est enregistré. La limite existante de quatre processus Servo actifs reste appliquée pour 24 adresses mémorisées. Après nettoyage, le projet reste à **1,34 Gio** : 2,36 Gio d’intermédiaires du workspace et 3,25 Gio de fichiers temporaires de ce lot ont été supprimés. Les empreintes des exécutables restent identiques et le smoke Servo passe encore. Les preuves de fluidité ci-dessous concernent le lot précédent et ses propres empreintes.

## Historique — Fluidité : préparation des images et onglets cachés

Le [rapport du lot fluidité](validation/fluidity-render-core.json) identifie les nouveaux
binaires installés et les [mesures détaillées](performance.md). Le desktop porte
le SHA-256 `ba1bde290c1f495c1592c2437abd890d1a2efc0248f1d9f6b6ca2e136ab6fc58`,
Servo `721a147565135747c50e068187f318525d3a236b8f45813ae8e91a430ea94a64`.

- Recyclage sûr des tampons RGBA et de conversion, files bornées et crédit de
  consommation : une image attendue par la GUI empêche les captures suivantes.
- Mises à jour adaptatives des textures, au plus 16 rectangles ; entrées envoyées
  avant préparation des pixels. Les générations clôturées ne republient plus
  d'événements tardifs et une fenêtre réduite demande l'état caché.
- Visibilité native : rAF/animations cachés arrêtés, timers ralentis,
  `document.hidden` et `visibilitychange` cohérents. Reprise, audio avec sortie
  simulée et exports cachés vérifiés.

**273 tests Rust de correction passent**, ainsi que trois bancs Rust explicites,
Clippy pour les packages du projet et les smokes des exécutables installés.
En 4K, le banc de préparation d'une image opaque passe de **14,21 à 5,25 ms**
et le lecteur isolé de **12,89 à 2,17 ms**. Le trajet réel Servo → acteurs → egui
observe environ **59,9 changements de texture/s** à 960 × 640 et 1920 × 1080,
avec **24/24 clics confirmés dans les pixels**. Les six contrôles d'animation
valident aussi 72/72 clics natifs, sans gel supérieur à 250 ms.

Les fenêtres d'arrière-plan comparées en ordre ABBA passent de 17–18 ticks CPU
à aucun tick observé sur 1,75 s, avec la même fixture et llvmpipe. La résolution
vaut 10 ms ; ce résultat ne signifie pas zéro consommation. Le readback GPU et
le transfert RGBA complet entre processus subsistent. Aucun classement face aux
autres navigateurs ni accélération GPU physique n'est revendiqué. Les détails
et les limites figurent dans les rapports liés.

Le nettoyage conserve les exécutables et les outils hors ligne : le projet
reste à **1.30 Gio**, et **3.27 Gio** d'intermédiaires natifs
ont été retirés de `/tmp`. Le lancement Servo et les deux clics passent encore
après ce nettoyage.

Après fermeture de l'ancienne instance, `./target/debug/genez` lance ce lot sans
recompiler. Les sections ci-dessous conservent les preuves historiques et leurs
empreintes propres.

## Historique — cœur de rendu, entrées et médias

Le moteur et le desktop optimisés sont installés. Le [rapport de ce lot](validation/render-core-upgrade.json) identifie leurs exécutables et les vérifications. Les mesures utilisent **llvmpipe**, pas un GPU physique ; les sorties sonores de la session restent inaccessibles dans cet environnement.

- **Graphisme** : sélection haute performance réessayée lorsque l’adaptateur par défaut reste logiciel, contexte retenu remis courant après les essais, WebGL 1/2 compilés par défaut avec ANGLE. Shaders, `readPixels` et pixels réellement exportés concordent pour les deux versions.
- **Cadencement** : une capture en vol, échéances de phase conservées malgré les transferts, réveils sur entrées/réponses/visibilité. Une sélection de page inchangée ne réveille plus les autres acteurs. Cible native configurable de 24 à 240 Hz, 60 Hz par défaut ; aucun taux physique d’écran n’est garanti.
- **Pointeur/clavier** : huit curseurs CSS vérifiés, cinq boutons, quatre modificateurs, répétition, Unicode et focus. Les événements enter/leave incluent correctement les ancêtres lors des entrées/sorties du viewport ; les transitions entre frères gardent leur ancêtre commun. La capture hors élément fonctionne ; le routage hors viewport reste incomplet.
- **Médias** : les objets et appels GStreamer du lecteur HTML et de la sortie Web Audio appartiennent à leurs workers. Les threads Script et de rendu audio utilisent des commandes/caches Rust sans attente de périphérique. Files bornées, budget PCM commun d’environ 40 ms, fermeture sans appel C côté Script. La reprise immédiate après `ended` attend un nouveau preroll après seek et une disponibilité réelle des données côté DOM.

**253 tests Rust réussissent** : 189 hôte, 49 moteur/média, 11 intégrations navigateur et 4 tests GPU purs extraits des sources et compilés isolément. Clippy passe pour les packages du projet ; les dépendances Servo conservent leurs avertissements existants. Les smokes des exécutables installés passent, dont deux clics DOM et cinq vues du desktop. Le patch vendored est reconstruit puis comparé octet par octet aux sources.

Les [six mesures d’animations](validation/animation-pipeline-after.json), trois secondes par scénario après échauffement, observent **59,557–60,236 changements visuels/s** pour CSS/rAF/Canvas2D et **51,202–53,571/s** pour WebGL en logiciel, avec 72/72 clics natifs et aucun gel supérieur à 250 ms ; intervalle maximal 43,241 ms. La fixture est inchangée mais le nouveau moteur anime désormais WebGL : ce n’est pas une comparaison à charge identique avec l’ancien binaire, ni un classement de navigateurs. Les [mesures au repos avant](validation/idle-before.json) et [après](validation/idle-after.json) observent 124 puis 8 changements volontaires de contexte du thread principal sur 2 s, sans nouvelle image. Les deux mesures CPU restent sous la résolution de 10 ms ; aucune réduction CPU chiffrée n’en est déduite, et la charge hôte diffère.

Les validations [audio et reprise](validation/media-hardware-core.json), [vidéo](validation/video-hardware-core.json) et [média mixte](validation/mixed-media-hardware-core.json) utilisent un `fakesink` explicitement demandé et confirment le PCM ainsi que 24 images vidéo distinctes. Les sondes système sans `fakesink` vérifient séparément [HTML média](validation/audio-output-environment.json) et [Web Audio](validation/webaudio-output-environment.json) : JavaScript, timers, getters et fermeture répondent malgré PulseAudio inaccessible. L’[ancien Web Audio](validation/webaudio-output-before-async.json) bloquait dès le constructeur et nécessitait un kill. Sans consommateur audio, la backpressure borne l’horloge Web Audio près de 40 ms ; cela ne prouve aucune audibilité. L’interface affiche la factory réellement ouverte, ou l’absence de confirmation.

**YouTube reste limité** : Servo 0.7 ne fournit ni `MediaSource` ni `SourceBuffer`. IntersectionObserver v1 et la lecture progressive fonctionnent, mais ne remplacent pas MSE. Web Animations, WebGPU et le partage de textures sans copie restent absents. Aucun fonctionnement complet de YouTube ni GPU physique n’est revendiqué.

Le nettoyage conserve les exécutables et outils hors ligne : le projet passe de **4,40 à 1,30 Gio**, avec **3,27 Gio** d’intermédiaires natifs supprimés séparément de `/tmp`. Le smoke desktop Servo passe encore après nettoyage, et les trois empreintes installées sont conservées.

Exécuter `./target/debug/genez` après fermeture de l’ancienne instance utilise ce lot sans recompiler. Le moteur installé porte le SHA-256 `ed0c4721c61ff0e5c1fb80c8e52d0564829b01c1a17c1e2c4e5f50d21ab85fa7`, le desktop `f00830ac1b027ac0dc79eb37fb1bd5bc275cba61959e0093020d83504790d3b7`. Les sections suivantes conservent leurs résultats historiques.

## Historique — UI plus sombre et plus contrastée

Le thème natif utilise désormais un fond graphite presque noir (`#0B0D10`), avec des panneaux plus sombres, des textes et icônes plus clairs et des séparations mieux visibles. La palette reste centralisée dans `theme.rs`. L’onglet actif se détache davantage ; les boutons, contrôles ouverts, curseurs et sélections de texte suivent les mêmes couleurs. L’agrandissement de **15 % du logo supérieur** est conservé. Les pixels des sites restent inchangés.

Vérifications ciblées : **46 tests desktop réussis**, un microbenchmark ignoré, compilation desktop optimisée réussie et smoke installé de cinq vues réussi. Les 16 exports CPU du vrai shell couvrent quatre tailles ; **12 272 403 pixels de page visibles** restent identiques aux images Servo sources. Deux captures représentatives sont conservées : [accueil](validation/dark-ui/minimal-home-1519x902.png) et [menu ouvert](validation/dark-ui/minimal-drawer-1519x902.png). Les contrastes calculés sur `CARD` sont **14,38:1** pour le texte, **7,70:1** pour le secondaire et **9,88:1** pour l’accent ; aucune conformité de tous les états n’en est déduite.

Le desktop mis à jour est installé dans `target/debug/genez`, SHA-256 **`ed534b9591052a88f17fbe0e0bac7124fa98ffc23874a978ee21ced5249d73cf`**. Servo n’a pas été reconstruit. Le [rapport de ce lot](validation/dark-ui/results.json) et les journaux `.tooling/validation/dark-ui-*.log` conservent les résultats. Ces captures hors écran ne constituent pas une validation de session graphique ou de GPU physique.

## Historique — Logo, compatibilité et typographie des pages

Ce lot intègre le logo original dans la barre supérieure, le menu développé et les données d’icône de fenêtre. Le PNG est déplacé vers `apps/genez-desktop/assets/brand/genez-logo.png` sans modification ; son décodage est partagé, et le dessin réutilise une texture proportionnelle avec mipmaps linéaires côté Glow. Les commandes et leur alignement conservent leurs rectangles existants.

Deux défauts concrets sont corrigés dans la chaîne de présentation des sites : l’identifiant par défaut avait perdu les marqueurs `rv`/`Firefox` du Servo embarqué, et les noms de police explicites ne bénéficiaient pas tous des substitutions Fontconfig. Le défaut reprend désormais `rv:153.0`, `Servo/0.7.0`, `Firefox/153.0` et `Genez/0.1` ; une commande des paramètres permet de le rétablir avant application. L’identité personnalisée reste possible.

Le diagnostic natif reproduit **Arial seul avec une largeur de 415 px**, égale au sérif de ce scénario, alors que Fontconfig choisit Liberation Sans. Le correctif Linux expose cet alias au moteur via quatre liens de polices dans un répertoire privé. Il conserve la configuration système, ne remplace pas une vraie Arial et respecte les configurations Fontconfig explicites. La préparation est bornée et différée dans le worker ; les onglets partagent sa durée de vie. Les fichiers et le cache sont supprimés avec le runtime, sans installation de police ni modification du DOM/CSS des pages. Le parcours d’énumération exact est vérifié dans [les sources de Servo vendues](https://github.com/servo/servo/blob/aac43a3f31a259f04a574f5ec4e959c943ad7cc7/components/fonts/platform/freetype/font_list.rs), et la règle de scan suit [la configuration Fontconfig](https://fontconfig.pages.freedesktop.org/fontconfig/fontconfig-user.html).

| Vérification du lot | Résultat |
| --- | --- |
| Tests ciblés | **120 réussis** : desktop 46, domaine 27, infrastructure 47 |
| Intégration native exécutée explicitement | **1 réussite supplémentaire**, soit **121 tests distincts** ; le microbenchmark et l’ancienne capture Google restent ignorés |
| Polices réelles DOM/Canvas | Arial et Liberation Sans concordent en normal, gras, italique et gras italique ; normale **401 px** pour la chaîne de référence, hauteur **18,4 px** ; sérif et sans-serif préservés |
| Styles et identité | `getComputedStyle(body).fontFamily` reste `Arial` ; `navigator.userAgent` correspond exactement au nouveau réglage |
| Logo | Trois tests : PNG/alpha, préparation partagée et icône, proportions/UV et absence d’upload répété |
| Captures du shell | 16 exports CPU, deux PNG représentatifs conservés ; **12 272 403 pixels de page visibles identiques** aux sources Servo, hors rectangles des panneaux |
| Clippy et build | Réussis pour les packages concernés, sans avertissement ; compilation desktop optimisée seulement, moteur Servo conservé |
| Exécutable installé | Copie atomique dans `target/debug/genez` ; smokes interne et Servo réussis, dont deux clics DOM avec compteur à 2 |

[Navigation avec le logo](validation/refinement/minimal-navigation-1519x902.png) · [Menu développé](validation/refinement/minimal-drawer-1519x902.png) · [Rapport complet](validation/refinement/results.json) · [Mesures après correction](validation/rendering-fonts-after.json). Le [diagnostic initial](validation/rendering-native-probe.json) décrit l’état avant substitution, et ne doit pas être interprété comme le résultat final.

Les captures Google fournies montrent des présentations différentes, avec une session connectée dans Firefox et un aperçu IA développé. Les deux requêtes anonymes de contrôle ont reçu une vérification JavaScript. **Le retour de la présentation Google complète n’est donc pas validé**, et aucune équivalence de pixels avec Firefox n’est revendiquée. Les vérifications locales prouvent la correction de l’alias Arial, l’identité configurée et la préservation des pixels sous le chrome ; elles ne valident pas toutes les API Web ou un GPU physique.

Le desktop installé après strip porte le SHA-256 **`5227b7ddd9a503e06c1cec5bd79ba0909b67cab972f2c4e7912deb2948b9da86`**. Le moteur reste **`f19309001b2d5b81e846ce61bf3d37b7bb8ccaf8f724f9ac31aa7cac7e204f39`**. Fermer Genez puis lancer `./target/debug/genez` utilise ce lot sans nouvelle compilation. Les journaux finaux sont dans `.tooling/validation/refinement-*.log`.

Pour répéter uniquement l’intégration native avec les mêmes fonctionnalités Cargo que le desktop, en conservant le moteur installé :

```sh
GENEZ_SERVO_RENDERER=software sh scripts/dev-local.sh test --profile browser --offline --locked \
  -p genez-desktop -p genez-infrastructure -p genez-domain \
  native_arial_alias_preserves_dom_css_canvas_faces_and_explicit_serif -- --ignored
```

Les sections suivantes conservent leurs résultats et exécutables historiques.

## Historique — Redimensionnement natif de la fenêtre — vérification ciblée

Ce lot corrige le redimensionnement de la fenêtre sans modifier le moteur Web, ses pixels ou ses contrats. `window_chrome.rs` remplace les huit `Area` de bord au premier plan par un contrôleur unique, exécuté avant les panneaux et la page. Il émet `BeginResize` dès l’appui primaire, avec bandes de **6 points** et coins de **14 points**, puis laisse le gestionnaire natif appliquer la taille et le minimum **900×620 points**. Le builder de fenêtre confirme explicitement `resizable(true)`.

| Vérification de ce lot | Résultat |
| --- | --- |
| Tests desktop | **43 réussis, 0 échoué, 1 microbenchmark ignoré** |
| Tests ajoutés | 4 intégrations du shell et 1 test unitaire de géométrie |
| Directions, DPI et panneaux | **72 combinaisons** : 8 directions × 3 densités × aucun panneau / menu de navigation / confidentialité |
| Propriété du geste | Une commande native dès l’appui primaire ; entrées Web et actions du chrome suspendues pendant le geste et sa frame de fin |
| Appuis refusés | Clic secondaire, glissement commencé au centre, lot appui/relâchement et transition ultérieure d’un autre bouton ne déclenchent pas de resize tardif |
| Annulation et modes de fenêtre | `PointerGone`, perte de focus et prochain appui récupérés ; aucune commande en mode maximisé ou plein écran |
| Clippy et compilation desktop | Réussis, package desktop seul ; moteur Servo non reconstruit |
| Installation et smokes installés | Copie atomique et strip effectués ; smokes interne et Servo relancés sur `target/debug/genez`, tous deux réussis |

Le test de géométrie et les intégrations vérifient les commandes de viewport natives et les entrées transmises au port de page. La priorité du curseur fait l’objet d’une inspection des sources, sans assertion explicite dans ces tests. Ils ne prouvent pas qu’un gestionnaire de fenêtres effectue réellement le geste : **aucune validation physique Wayland, X11 ou Windows n’a été réalisée en session graphique**. Le parcours Wayland/winit est audité dans les sources disponibles ; la nouvelle demande utilise directement l’événement primaire. Le correctif vise la concurrence des huit couches au premier plan et le filtrage du bouton primaire.

La correction supprime huit surfaces de hit-test, sans ajouter de marge au site, de timer ou de polling. Aucun benchmark de performance, parcours Internet ou résultat GPU supplémentaire n’est revendiqué. [Le rapport machine](validation/window-resize.json) regroupe les preuves ; les journaux sont conservés dans `.tooling/validation/window-resize-*.log`. Voir [le fonctionnement du contrôleur de fenêtre](implementation/native-ui.md).

Le desktop corrigé est installé et se lance directement avec `./target/debug/genez`, sans recompilation. Son SHA-256 après strip est **`bc3def0260969b6c37b611476a84344a922429b65ce0f5e2c24fddcabf37a953`**. Le moteur Servo n’a pas été reconstruit. L’empreinte `661caf…` de la section suivante appartient au lot Minimal précédent.

Les sections suivantes conservent les preuves des lots précédents et leurs empreintes propres ; leurs exécutables et captures ne valident pas le geste physique de redimensionnement.

## Historique — GENEZ Minimal Desktop, rendu et interactions

Ce lot applique le cahier de refonte Minimal Desktop au desktop egui existant, sans changer Servo ni son IPC. La géométrie est de **42 points pour les onglets, 53 pour la navigation et 56 pour le rail** ; le chrome supérieur occupe donc **95 points**. Le menu superposé mesure **260 points**, les popovers **352 points**. Les surfaces sont opaques dès leur ouverture, avec un survol de 150 ms ou immédiat lorsque les mouvements sont réduits. TLS et pistage restent « Non évalué » ; aucune connexion Wallet ni permission par origine n’est simulée.

L’utilisateur a autorisé une vérification ciblée de cette refonte : compilation du desktop, tests de présentation et captures. Le moteur déjà installé est réutilisé, sans reconstruction ni modification de son empreinte.

| Vérification du lot | Résultat |
| --- | --- |
| Tests du package desktop | **38 réussis, 0 échoué, 1 microbenchmark ignoré** ; 8 tests Minimal inclus |
| Géométrie et HiDPI | Quatre tailles, échelles 1 / 1,25 / 2 ; viewport sans panneau par défaut, alignements de l’adresse et des commandes |
| Onglets et faible hauteur | 24 onglets, défilement, accès au nouvel onglet et sélection visible ; menu utilisable au clavier à 1024×620, focus rendu au déclencheur après `Échap` |
| Panneaux et entrées | Menu/confidentialité superposés sans resize ni nouvel upload de texture ; clic extérieur et `Échap` ne traversent pas vers la page |
| Raccourcis et états | Favoris, historique, téléchargements, menu, plein écran ; chargement sans déplacement des contrôles ; aucune affirmation TLS non mesurée |
| Captures natives | **16 PNG**, quatre tailles × accueil / navigation / menu / confidentialité ; sélection inspectée visuellement |
| Préservation de la page | **12 272 403 pixels visibles strictement identiques** aux quatre images Servo sources ; seuls les rectangles des panneaux sont exclus |
| Compilation desktop optimisée | Réussie en profil `browser`, package desktop seul ; Servo non reconstruit |
| Clippy desktop toutes cibles | `--all-targets --no-deps -- -D warnings` réussi, aucun avertissement |
| Installation `target/debug/genez` | Copie atomique du desktop optimisé et strip effectués ; les deux smokes ont été relancés avec succès depuis ce chemin |

Le smoke interne a rendu **5 vues, 32 654 sommets et 240 commandes HTML/CSS**. Le smoke Servo a rendu **5 vues, 35 312 sommets et deux vraies images de 1264×765**, avec deux clics DOM et le compteur attendu à 2. Les deux smokes ont ensuite été répétés avec succès sur le desktop installé. Ces parcours utilisent le moteur conservé du lot précédent ; ils ne reconstruisent pas Servo.

Lors de ce lot Minimal, le desktop installé portait le SHA-256 après strip `661caf3c543a96c95f99bd3281a7c1a2a0b62d77d083e55c7230f2ea72ef204d`. **Cette empreinte est historique** ; l’état du desktop après correction du redimensionnement est décrit en tête de page. [Le bilan machine du lot Minimal](validation/minimal/results.json) regroupe ses résultats ; [le manifeste des artefacts](validation/minimal/artifacts.json) conserve les empreintes de ses captures. Les journaux de ce lot sont dans `.tooling/validation/minimal-*.log`.

Les tests Minimal utilisent le véritable shell egui avec une implémentation de port d’enregistrement pour les scénarios d’entrées. Les captures utilisent les textures réelles de Servo, issues du document local inchangé `crates/genez-application/fixtures/welcome.html` ; aucun site n’est recréé par des composants egui. Les PNG sources, dimensions, SHA du moteur, SHA du HTML et renderer sont conservés dans [la provenance Servo](validation/minimal/servo-source.json). [Le manifeste des captures](validation/minimal/capture-source.json) consigne les 16 fichiers et le contrôle pixel par pixel.

| Fenêtre | Viewport CSS | Navigation | Menu ouvert | Confidentialité | Accueil |
| --- | --- | --- | --- | --- | --- |
| 1024×768 | 968×673 | [PNG](validation/minimal/minimal-navigation-1024x768.png) | [PNG](validation/minimal/minimal-drawer-1024x768.png) | [PNG](validation/minimal/minimal-security-1024x768.png) | [PNG](validation/minimal/minimal-home-1024x768.png) |
| 1366×768 | 1310×673 | [PNG](validation/minimal/minimal-navigation-1366x768.png) | [PNG](validation/minimal/minimal-drawer-1366x768.png) | [PNG](validation/minimal/minimal-security-1366x768.png) | [PNG](validation/minimal/minimal-home-1366x768.png) |
| 1519×902 | 1463×807 | [PNG](validation/minimal/minimal-navigation-1519x902.png) | [PNG](validation/minimal/minimal-drawer-1519x902.png) | [PNG](validation/minimal/minimal-security-1519x902.png) | [PNG](validation/minimal/minimal-home-1519x902.png) |
| 1920×1080 | 1864×985 | [PNG](validation/minimal/minimal-navigation-1920x1080.png) | [PNG](validation/minimal/minimal-drawer-1920x1080.png) | [PNG](validation/minimal/minimal-security-1920x1080.png) | [PNG](validation/minimal/minimal-home-1920x1080.png) |

La capture des pages est reproductible avec [le script dédié](../scripts/capture-minimal-page.py), qui exécute le moteur réel hors réseau. Pour régénérer les captures de l’interface à partir des PNG sources conservés :

```sh
GENEZ_MINIMAL_CAPTURE_DIR=/tmp/genez-minimal-captures \
GENEZ_MINIMAL_PAGE_FRAME="$PWD/docs/validation/minimal/source" \
sh scripts/dev-local.sh test --profile browser --offline --locked -p genez-desktop \
  export_minimal_captures_only_when_requested -- --nocapture
```

La fenêtre de test hors écran ne valide pas une session Ubuntu interactive. Le renderer mesuré est **llvmpipe logiciel** ; aucun résultat GPU physique ni Windows n’est revendiqué. Le document local ne prouve pas le comportement d’un site Internet donné. Aucun benchmark de latence Internet, classement entre navigateurs, mesure de consommation ou comparaison de performance avant/après n’a été relancé pour cette refonte. Le microbenchmark ignoré n’est pas compté comme une réussite. Voir [la conception de l’interface](implementation/native-ui.md).

## Historique — première passe Minimal sans compilation

La première passe Minimal avait reçu uniquement formatage et inspection statique, conformément à la consigne utilisateur alors active. Elle définissait une barre de navigation de 48 points et ne produisait aucune capture ou exécutable validé. Le lot Minimal Desktop suivant a porté cette barre à 53 points et a fait l’objet de vérifications ciblées autorisées séparément.

Les exécutables, empreintes, comptes de tests et mesures des sections suivantes concernent **les lots précédents**. Les captures `genez-home*.png` et `chrome-*.png` montrent les interfaces antérieures et ne prouvent pas le nouveau rendu Minimal Desktop.

## Historique — audio, horloges et interactions

Les exécutables installés sont compilés en profil `browser` optimisé. Les essais
natifs utilisent le moteur conservé après `strip`, SHA-256
`f19309001b2d5b81e846ce61bf3d37b7bb8ccaf8f724f9ac31aa7cac7e204f39`.

| Vérification de ce lot | Résultat |
| --- | --- |
| Workspace, profil optimisé et dépendances hors ligne verrouillées | 227 tests réussis ; 13 ignorés explicitement |
| Package moteur : protocole, politiques, refresh driver, IPC | 29 tests réussis |
| Backend GStreamer réel : PCM, flux A/V, seek, replay, EOS, cycle de vie | 7 tests réussis |
| Intégrations Browser/Servo exécutées séparément | 11 réussies |
| Formatage Rust, patch reproductible et Clippy Genez toutes cibles `-D warnings` | Réussis |
| HTML audio / Web Audio | WAV 2 s, clic natif, promesse play, pause, seek, fin, PCM non nul, fermeture et horloge figée |
| HTML vidéo | WebM/VP8, 24 images réellement différentes, fin et position terminale correctes |
| Graphisme et entrées | CSS/rAF/Canvas2D, pixels modifiés, trois clics natifs, deux transitions de focus, aucun signal superflu au repos |
| Régressions natives | Formulaires, Standard mémoire, confidentialité/CORS et courtier réussis |
| Exécutables installés | Desktop Servo/interne, CLI Servo et PNG réussis |

Ces **274 tests Rust distincts** comprennent les 11 intégrations natives exécutées
à part ; les smokes Python et desktop sont des parcours supplémentaires. Les
13 tests ignorés du workspace comprennent les intégrations, la capture Google
historique et le microbenchmark CPU. Les avertissements des forks Servo amont
restent distingués des lints du code Genez.

Les rapports [audio](validation/media-after.json) et [vidéo](validation/video-after.json)
portent l’empreinte exacte du moteur. Le sink `fakesink` est sélectionné
explicitement pour les essais dans cette sandbox ; ils prouvent le décodage, les
horloges et les contrôles, sans prouver l’audibilité physique. Le pilote mesuré
est `llvmpipe (LLVM 21.1.8, 256 bits)`, en rendu logiciel : `/dev/dri` n’est pas
accessible ici. L’accès à la session PulseAudio est également restreint.
Le test réseau natif retourne **SKIP 77 / EPERM** à la création des sockets ;
aucune validation de navigation Internet complète n’en est déduite.

L’API expérimentale Web Animations de Servo 0.7 renvoie des objets inertes et
ses bindings sont incomplets. Son activation a été testée puis rejetée ; elle
reste masquée et `ready.web_animations` vaut `false`. Les animations CSS et rAF
restent disponibles. WebGL/WebGPU, MSE/DRM et certaines fonctions média restent
à compléter. Voir [le diagnostic et les mesures d’animation](animations.md),
[le backend audio](audio.md) et [les priorités restantes](roadmap.md).

Les six scénarios d’animation finaux passent : **59,616 à 60,118 changements
visuels/s**, intervalle maximal **33,426 ms**, aucun gel supérieur à 250 ms,
**72/72 clics natifs** et erreur d’horloge maximale **0,93 ms**. Ces mesures
locales logicielles ne constituent pas une comparaison de navigateurs du marché.
Le [bilan machine](validation/hardware-audio-interactions.json) regroupe les preuves.

Après validation, le nettoyage ramène le projet de **8,62 à 1,28 Gio**, soit
**7,34 Gio libérés** ; le target média temporaire hors projet est aussi supprimé.
Les empreintes des trois exécutables sont inchangées après nettoyage. Les smokes
desktop par défaut, interne, CLI/PNG et audio passent encore depuis les chemins
installés, sans les intermédiaires Cargo.

Le patch natif vérifie six archives authentifiées et reconstruit 1 022 fichiers,
dont 27 modifiés, octet par octet. Son SHA-256 est
`921ab6281fa9292e5ba16bafc13131a8b00e9c119957ad1cc60892482881efc3`.
Les sections suivantes conservent les résultats des lots du 17 octobre.

## Performance : profil optimisé et présentation événementielle

Le lot de performance est validé sur les exécutables optimisés réellement installés puis conservés après `strip`. Le profil `browser` active `opt-level=3` pour le navigateur et le moteur. Le chemin vivant négocie du RGBA brut, conserve la texture, évite les transferts identiques et ne capture que l’onglet présenté. Les invalidations sont regroupées sans perdre l’unique signal sous charge ; les exports PNG restent disponibles.

| Vérification du lot | Résultat |
| --- | --- |
| Workspace, profil `browser`, hors ligne et verrouillé | **220 tests réussis**, 13 ignorés explicitement |
| Intégrations réelles Browser/Servo, exécutées séparément | **11 réussies**, reprise d’une surface cachée comprise |
| Package Servo avec runtime et writer | **26 tests réussis** |
| Réponse Google capturée : accents/charset | **1 test réussi** |
| Formatage et Clippy toutes cibles `-D warnings`, deux packages | Réussis |
| Scénarios natifs | Standard mémoire, 18 formulaires, 5 contrôles de confidentialité/CORS, courtier et smoke PNG réussis |
| Après installation, nettoyage et strip | Smokes desktop Servo/interne, CLI Servo et export PNG réussis |

Ces **258 tests fonctionnels distincts** excluent le microbenchmark de présentation, exécuté séparément. Les 13 tests ignorés du workspace comprennent les 11 intégrations natives, la capture Google et ce microbenchmark. Les tests sans runtime du protocole sont inclus dans les 26 tests du package moteur.

Sur deux documents locaux de 1 312 × 788 pixels, 24 défilements par document et le renderer réellement annoncé `llvmpipe (LLVM 21.1.8, 256 bits)`, le délai médian jusqu’aux pixels modifiés reçus passe de **416,7 à 15,5 ms** pour l’article et de **864,2 à 23,7 ms** pour les cartes. Les p95 après modification sont **18,9 et 28,7 ms**. Les rapports [avant](validation/perf-before-visible.json), [RGBA après](validation/perf-after.json), [PNG sur le même binaire optimisé](validation/perf-after-png.json) et [présentation CPU](validation/perf-presentation.json) séparent les coûts. Les [conditions et limites détaillées](performance.md) précisent les mesures : elles n’incluent ni Internet, ni téléversement GPU, ni écran physique, ni comparaison avec d’autres navigateurs.

Le contrôle des sockets reste **SKIP 77 / EPERM** dans cet environnement. Le patch natif est reproduit à partir de six archives, 1 022 fichiers et 22 fichiers modifiés, SHA-256 `753392949133bf372b7046238a1e5d799671b7f381042ef17aebdfc6ca351bfa`. Les journaux de ce lot sont dans `.tooling/validation/perf-*` ; les sections suivantes conservent les validations des lots précédents.

Après installation, le nettoyage ramène le projet de **7,62 à 1,27 Gio**, soit **6,35 Gio libérés**. Les trois exécutables conservés dans `debug/` proviennent du profil optimisé `browser`. Les mesures finales utilisent l’empreinte exacte du moteur conservé après nettoyage.

## Affinements du chrome après la capture de 21 h 34

Les **22 tests desktop** passent, dont quatre nouveaux tests sur les alignements et la molette. Le champ URL, son texte, son cadenas et ses commandes partagent le même axe, au repos et en édition, sur quatre largeurs (900, 1320, 1521 et 1774 points) et trois densités natives (1, 1,25 et 2). Les interactions vérifient le retour à l’URL chargée après `Échap` et après un clic hors du champ, sans perdre les paramètres pendant l’édition.

Les captures [au repos](validation/chrome-refined.png) et [en édition](validation/chrome-editing.png) proviennent des vrais widgets egui, avec une URL et un titre de test longs. Elles montrent uniquement les deux bandes du chrome ; aucun site Internet n’est chargé pour ces fixtures.

Le test direct du moteur Servo confirme le défaut de signe : `dy=-96` restait à `scrollY=0` ; `dy=+96` atteint `scrollY=96`. PageDown, End, Home et ArrowDown fonctionnent également. Les tests de l’adaptateur couvrent les deux axes, les unités point/ligne/page et l’absence de défilement lorsque le pointeur est hors de la page. Aucun changement du moteur natif n’est nécessaire.

Clippy toutes cibles `-D warnings`, formatage et compilation desktop passent. Les vérifications workspace et natives de la refonte précédente restent consignées ci-dessous ; les journaux spécifiques de cet affinage sont dans `.tooling/validation/refine-*`.

Validation sur Linux x86_64 avec Rust 1.99.1, après activation du mode Standard natif par défaut, conservation du contexte par onglet, navigation/historique natifs et correction des routes SPA et transitions de chargement. Les profils protégés et leurs tests restent disponibles. Les deux `Cargo.lock` sont conservés. Les six crates Servo modifiées sont fournies avec [provenance](../engines/genez-servo/vendor/upstream.json), [correctifs](../engines/genez-servo/vendor/genez.patch) et licence MPL-2.0. Les commandes utilisent la chaîne et les caches provisionnés dans `.tooling/`.

## Tests et compilation

| Vérification | Résultat |
| --- | --- |
| `cargo fmt --all -- --check` | Réussi |
| `cargo check --workspace --all-targets --offline --locked` | Réussi |
| `cargo test --workspace --offline --locked` | **209 tests réussis**, 10 intégrations Servo et 1 test de capture HTTP explicitement ignorés dans cette commande |
| `cargo clippy --workspace --all-targets --offline --locked -- -D warnings` | Réussi, aucun avertissement |
| `cargo build --workspace --offline --locked` | Réussi |
| `cargo test -p genez-cli --test servo_browser --offline --locked -- --ignored --test-threads=1` | **10 intégrations réelles Servo réussies**, exécutées séparément |
| `sh engines/genez-servo/dev-local.sh test-runtime` | **14 tests** de politique/protocole/headers/préférences réussis |
| `sh engines/genez-servo/dev-local.sh test` | 10 tests sans dépendances natives, inclus dans les 14 ci-dessus |
| Servo : build, check, formatage et Clippy toutes cibles `-D warnings` | Réussis |
| Test Rust sur la réponse Google capturée, lancé avec `--ignored` et `GENEZ_TEST_*_FIXTURE` | **1 test réussi**, accents, octets et charset d’origine vérifiés |

Cela représente **234 tests distincts réussis**, en plus des smokes natifs et des scénarios Python du moteur réel. Les intégrations nécessitant Servo sont ignorées dans le CI ordinaire, qui ne compile pas ses dépendances natives ; elles ont bien été exécutées ici. Le CI exécute aussi les dix tests de protocole/politique sans runtime natif. Le test de capture Google demande des fichiers externes et ne rend pas le CI dépendant d’un site Internet. Clippy Genez passe avec `-D warnings` ; les dépendances Servo vendored émettent des avertissements amont, auparavant masqués par Cargo pour les dépendances du registre.

Répartition : 209 tests workspace, 10 intégrations navigateur/Servo, 14 tests du package moteur et 1 test de décodage d’une réponse HTTP Google capturée. Les 10 tests de protocole sans runtime sont inclus dans les 14 du moteur.

## Refonte antérieure de l’interface native

Cette section décrit l’ancienne interface, remplacée dans les sources par GENEZ Minimal. L’accueil et le chrome avaient été rapprochés de la première maquette : décor cosmique embarqué, mot-symbole fin, recherche, raccourcis, cartes illustrées, rail contextuel, favoris et historique de session. Les contrôles de fenêtre remplaçaient les décorations natives ; le déplacement, le redimensionnement et les commandes fermer/réduire/agrandir étaient raccordés aux commandes de viewport. Les fonctions Wallet, IA locale, extensions, téléchargements et flux d’actualités étaient signalées comme absentes. Voir [l’architecture actuelle de l’interface](implementation/native-ui.md).

Les captures historiques [1774×887](validation/genez-home.png), [1320×860](validation/genez-home-medium.png) et [900×620](validation/genez-home-compact.png) proviennent des formes et textures egui réelles de cette ancienne interface, rendues par l’export CPU `--preview`. Elles avaient été inspectées visuellement. Elles ne constituent ni une session X11/Wayland interactive, ni une validation de GENEZ Minimal.

Cette passe ajoute **14 tests** : huit sur la contre-pression des files Servo, deux sur la capture CPU et quatre sur la sélection/fermeture des onglets au pointeur, la soumission d’une recherche Unicode, les favoris et l’historique sans fausses visites. Les **209 tests workspace** et les **10 intégrations navigateur/Servo** ont été exécutés pour cette refonte ; les validations du package moteur et de la réponse HTTP capturée sont conservées du lot précédent, dont les sources natives ne changent pas ici. Clippy toutes cibles `-D warnings`, compilation workspace et formatage passent. Les logs de ce lot sont dans `.tooling/validation/ui-*`.

## Mode Standard par défaut

Le desktop exige Servo au lancement et sélectionne Standard. Le contrôleur ouvre directement un WebView réseau, sans requête HTTP ni parsing HTML dans le parent. Les deux tests initiaux du nouveau contrôleur et ses régressions vérifient cette absence de second transport/moteur JS, le maintien du même worker sur navigation/rechargement/historique, l’invalidation à la purge, les routes `#…`, la conservation du chargement malgré une ancienne frame et les URI Blob/Data/About bornées. Le heartbeat tolère les erreurs de pipeline transitoires sans neutraliser son délai : 30 secondes cumulées si le pipeline natif est absent pendant un chargement, 5 secondes pour un probe silencieux bloqué.

Le test [standard_memory_smoke.py](../engines/genez-servo/tests/standard_memory_smoke.py) passe **trois scénarios avec Servo réel** sans socket :

- Profil Standard réel par défaut, fragment initial conservé, cookies HTTP et DOM et protection HttpOnly, `localStorage`/`sessionStorage` conservés à travers formulaire POST, navigation, retour/suivant et rechargement ; historique natif borné ; `eval`/`Function`, worker Blob et cadres ordinaires/opaques. Les réponses HTTP sont des ressources mémoire déterministes ; il ne valide pas un envoi réseau réel.
- Laboratoire Standard : tentatives Fetch, image, iframe et workers HTTP/Blob sans autorisation de réseau sortant.
- JavaScript désactivé par préférence native : script de page inactif, formulaire POST soumis par véritable pointeur natif. Les CSP du serveur restent appliquées.

Le test [standard_network_smoke.py](../engines/genez-servo/tests/standard_network_smoke.py) couvre des serveurs HTTP locaux, POST JSON et formulaire, cookies/rechargement, CDN, iframe, CORS autorisé/refusé et WebSocket. **Il est non exécuté ici : SKIP, code 77**, car la sandbox interdit la création de sockets (`EPERM`). Ce résultat n’est pas compté comme un succès. Il est prêt à être exécuté sur Ubuntu hors de cette restriction :

```sh
LD_LIBRARY_PATH="$PWD/.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu" python3 engines/genez-servo/tests/standard_network_smoke.py .tooling/servo-target/debug/genez-servo
```

IndexedDB reste désactivée faute de backend transactionnel complet. Les cookies et données ne sont pas partagés entre onglets et restent temporaires. Aucune compatibilité universelle, session graphique interactive ou navigation Internet complète de Genez n’est revendiquée.

## Parcours réel du navigateur Servo

Les dix tests des profils protégés de [servo_browser.rs](../apps/genez-cli/tests/servo_browser.rs) utilisent le véritable contrôleur `Browser`, `ServoPageRuntime`, le processus Servo/SpiderMonkey, son compositeur et le courtier binaire. Seul le transport HTTP est une fixture déterministe.

Ils vérifient :

- Modules ES avec dépendance et top-level await, DOM/CSSOM, CSS après redirection et URL d’image CSS relative à la réponse finale.
- PNG binaire réellement décodé par Servo, images de rendu RGBA, deux clics conservant le compteur, redimensionnement et deux onglets aux realms distincts.
- `preventDefault`, navigation de lien vers une nouvelle génération, purge et disparition des processus.
- CSP originale du serveur empêchant l’exécution du module. Un préchargement Servo peut précéder son refus d’exécution ; téléchargement et exécution ne sont pas assimilés.
- SRI : script au SHA-256 attendu exécuté, script aux octets altérés téléchargé puis refusé avant exécution.
- Boucle JavaScript infinie arrêtée par la surveillance du thread JS, récupération dans une nouvelle génération, User-Agent personnalisé et arrêt UI asynchrone.
- Laboratoire local avec profil Verrouillé, JavaScript désactivé et aucun appel réseau.
- Origine HTTP(S) réelle, `navigator.cookieEnabled` faux, écriture `document.cookie` sans effet et getters WebStorage refusés par défaut.
- Fetch/XHR GET, HEAD sans corps, erreur HTTP 404 avec son corps, redirection suivie/refusée/manuelle, refus de POST et Authorization avant transport, redirection vers un autre port bloquée en politique même origine.
- CORS serveur autorisé/refusé, en-têtes exposés, prévol OPTIONS avec Content-Type et en-tête personnalisé, prévol refusé empêchant GET, modes credentials et `no-cors`, refus d’un Fetch `same-origin` vers une autre origine et des WebSocket.
- Documents HTML originaux Windows-1252 : accents et charset natifs préservés ; formulaire GET et paramètre historique `ie=ISO-8859-1` avec accents encodés correctement. Le chemin des adaptateurs Unicode conserve explicitement UTF-8 malgré une ancienne déclaration `<meta>`.
- Stockage PageMemory activé explicitement : isolation entre onglets, présence native Local/Session, effacement acquitté puis données absentes, quota natif refusant une valeur de 6 Mio, perte au rechargement et absence des valeurs privées dans le journal.

Les dix tests applicatifs de page vivante couvrent aussi les réponses tardives après purge, navigation en arrière-plan, chargement/titre arrivant avant la fin du travail parent, échec moteur avant cette fin, adresse/historique/origine après redirection, représentation HTML échappée de `text/plain` et maintien de l’ancien instantané de stockage jusqu’à confirmation, ainsi que l’affichage de corps HTML HTTP 404 avec audit en échec et CSP conservée. Les tests du courtier couvrent redirections natives, tiers, MIME, cookies, méthodes/en-têtes, polices/images binaires, budgets, décodage PNG, frames regroupées et métadonnées bornées avant mise en file. Les régressions UI vérifient l’absence de fallback visuel après erreur Servo, l’oubli des filtres privés à la purge et le profil Équilibré conservant le refus des cookies avec Servo.

## Rendu et exécutables

| Commande | Résultat |
| --- | --- |
| `./target/debug/genez --smoke-test` | Sélection automatique Servo ; 5 vues, **56 508 sommets**, 2 images présentées en 1112×748 ; deux clics DOM vérifiés, compteur = 2 |
| `./target/debug/genez --internal --smoke-test` | 5 vues, **51 938 sommets**, 240 commandes HTML/CSS peintes |
| `./target/debug/genez-inspect --servo --demo` | Inspection avec session Servo et frame réelle, laboratoire hors réseau |
| `./target/debug/genez-inspect --servo --render-png docs/validation/servo-browser-page.png --demo` | Capture réelle **800×600**, après vérification que le document est parsé |
| `./target/debug/genez-inspect --render-svg docs/validation/internal-core.svg --demo` | 27 boîtes, 240 commandes ; SVG autonome |
| `genez --servo --internal` | Erreur explicite, options contradictoires |
| Chemin `GENEZ_SERVO_EXECUTABLE` explicite absent | Erreur explicite, aucun fallback silencieux |

La [capture du navigateur Servo](validation/servo-browser-page.png) provient du chemin intégré à l’application. Elle représente le viewport de page, pas une capture de la fenêtre desktop. Le [SVG interne](validation/internal-core.svg) et son [aperçu PNG](validation/internal-core.png) proviennent de la liste de dessin réelle, avec police monospace cohérente ; le PNG interne est rasterisé par librsvg/Cairo.

Le test Python [broker_smoke.py](../engines/genez-servo/tests/broker_smoke.py) vérifie directement le protocole réel : images binaires, base CSS redirigée, modules, UA, intersection CSP, MIME/nosniff, confidentialité, navigation/fragment, scroll, ping, 64 requêtes en attente et annulation après 15 secondes, refus des schémas non HTTP, JavaScript désactivé et laboratoire Verrouillé. L’ancien smoke de bundle mémoire reste compatible ; sa [capture standards](validation/servo-standards.png) est conservée.

[privacy_smoke.py](../engines/genez-servo/tests/privacy_smoke.py) passe cinq scénarios natifs : politiques RejectAll et PageMemory avec origine/CORS/prévols/cookies, puis stockage sur IPv4, `localhost` et IPv6. Ces trois hôtes sont réellement inspectés puis effacés ; le quota et l’acquittement sont vérifiés. Aucune API JavaScript de remplacement n’est injectée pour produire les garanties natives.

Le test [forms_smoke.py](../engines/genez-servo/tests/forms_smoke.py) passe **18 scénarios natifs** : formulaires GET, saisie Unicode et Entrée avec bouton/`formaction`, CSP `form-action` et sandbox serveur, `preventDefault`, refus POST avant navigation même vers l’URL courante, cadre refusé, soumission par pointeur sans JavaScript, lots de texte excessifs refusés avant mutation et encodage historique Windows-1252 depuis les octets originaux.

## Régression Google.fr

Une réponse réelle a été capturée avec `curl -fsSL -D /tmp/genez-google-headers.txt -o /tmp/genez-google-body.bin https://www.google.fr/`. Elle redirige vers Google.com et déclare `text/html; charset=ISO-8859-1`, avec un `meta` UTF-8 contradictoire et des octets non UTF-8. Le nouveau décodeur Rust conserve correctement « Recherche avancée » pour l’inventaire ; Servo reçoit les octets et l’en-tête d’origine et expose `windows-1252` conformément à Encoding Standard.

Le moteur réel affiche le français, un formulaire et son champ de recherche. Un clic réel de soumission après saisie de « Rust café » demande une navigation contenant `q=Rust+caf%E9` et `ie=ISO-8859-1`. La [capture Google](validation/google-encoding.png) mesure 1 100×760. Les six sous-ressources absentes de la capture sont refusées, ce qui explique notamment le logo absent ; cette preuve porte sur le document et sa navigation demandée, sans validation d’une recherche Internet complète dans Genez. Les tests d’intégration séparés valident le passage du formulaire jusqu’au transport parent simulé.

Les tests desktop couvrent aussi la recherche DuckDuckGo avec encodage de la requête, les domaines/ports/IPv6, le refus des schémas et identifiants, Ctrl+L, Échap, le cycle des onglets et le collage Unicode groupé. Les décompresseurs gzip/Brotli/deflate et les budgets sont testés sans serveur local.

## Reproduction et limites

Dans cet espace, utiliser `sh scripts/dev-local.sh` devant les sous-commandes Cargo pour réutiliser la chaîne locale. Le helper n’installe et ne télécharge rien. Les commandes Servo utilisent leur helper séparé ; voir [son guide](../engines/genez-servo/README.md). Hors de cet espace, une installation Rust et les dépendances natives documentées sont nécessaires ; retirer `--offline` si le cache est vide.

Les journaux de cette passe sont conservés dans `.tooling/validation/standard-*`, notamment les tests workspace/Servo, les smokes Standard mémoire, profils protégés et desktop, la reproduction du patch natif et le SKIP explicite du test réseau. Les traces antérieures `web-*` conservent la régression Google capturée. Les [résultats et empreintes des artefacts](validation/results.json) sont conservés séparément.

Les tests desktop utilisent egui, ses polices, textures et tessellation réels hors écran. Une session graphique interactive n’a pas été validée ici. Les navigations Internet réelles, mesures prolongées de performance/RSS/GPU, WPT et Test262 ne sont pas validées. Servo conserve notamment une limite LoadComplete avec certains cadres refusés par CSP ; le chemin de frame vivante évite d’en dépendre pour afficher une page.

Standard délègue corps de requête, formulaires POST, workers et WebSocket au moteur natif et conserve le stockage pendant les navigations du même onglet ; le courtier des profils protégés garde ses restrictions. Le raccordement ne fournit pas encore de sandbox OS forte, de profil partagé/persistant entre onglets, IndexedDB complète ou multimédia/GPU complet. Les lectures Fetch/XHR et leurs contrôles natifs sont validés sur les cas ciblés ci-dessus, sans revendication de conformité exhaustive. Le chemin vivant négocie le transfert RGBA différentiel, avec repli RAW complet, cible configurable de 24 à 240 Hz (60 par défaut), texture persistante et réveil événementiel ; les [mesures ciblées](performance.md) ne constituent pas un classement de vitesse globale ni une conformité universelle. Les garanties détaillées figurent dans [security.md](security.md) et les travaux restants dans [roadmap.md](roadmap.md).

Après validation, le nettoyage a ramené le projet de **7,94 Gio à 1,39 Gio**, soit **6,55 Gio libérés**. Les exécutables et bibliothèques restent présents ; les smokes desktop Standard/Servo et interne passent de nouveau après nettoyage et strip. Le patch natif reste reproductible depuis les archives comprimées conservées.

Après cette refonte, le nettoyage conserve les trois exécutables et les assets : **3,63 Gio → 1,40 Gio**, soit **2,23 Gio libérés**. Le binaire conservé répond à `--help` et repasse le smoke Servo réel après suppression des fichiers de compilation.
