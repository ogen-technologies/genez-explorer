# Genez — moteur Servo

Exécutable Servo 0.7.0 / SpiderMonkey / WebRender, compilé séparément du workspace.
Le desktop utilise ce moteur par défaut avec le profil **Standard** ; `--internal`
choisit explicitement le laboratoire Rust. Le runtime échange des commandes et
événements JSONL bornés et des frames RGBA binaires, sans objet DOM/JS traversant l’IPC.
Les résultats effectivement exécutés figurent dans [la validation](../../docs/validation.md).

## Modes d’exécution

- **Standard par défaut** : réseau natif Servo, cookies du profil, JavaScript et
  stockage de l’onglet. `open {native_navigation:true,url,...}` charge directement
  le document réseau, sans HTML téléchargé dans le parent. Aucun CSP/sandbox ou
  en-tête restrictif Genez n’est ajouté ; TLS, CORS, CSP serveur et SRI restent natifs.
  Navigate/Reload/Back/Forward conservent le WebView et ses données ; les événements
  History/Navigation reflètent les URL, fragments et l’historique JavaScript.
- **Équilibré** (`BalancedInteractive`) utilise le transport natif avec cookies
  temporaires ou refusés, filtrage de domaines et option HTTPS uniquement.
- **Lecture filtrée** (ancien `Balanced`), **Strict** et **Verrouillé** utilisent
  le HTML initial en mémoire et le courtier Genez optionnel
  avec `brokered:true`. GET CSS/scripts/images/polices, Fetch/XHR GET/HEAD et OPTIONS
  de prévol conservent le contrôle du parent. Ces profils gardent leurs filtres,
  budgets, refus des cookies et CSP Genez supplémentaire. Verrouillé est hors ligne.

`ready` annonce `document_bytes`, `native_navigation`, `raw_frames`, le nom réel
OpenGL `renderer`, son `renderer_backend` et le mode réseau actif
`native_network`. Il annonce aussi `focus_events`, `advanced_input`, `cursor_events`,
`audio_backend`, `webgl`, `media_source`, `web_animations` et `refresh_rate_hz`.
`audio_backend: "gstreamer-native"` décrit
la disponibilité des bibliothèques/plugins, sans promettre une sortie physique
ouverte ; `unavailable` signale une dépendance absente et `disabled` un binaire
compilé sans la feature média. `WebResourceLoad::allow_native` autorise
explicitement le transport ; Drop/annulation/canal fermé restent en refus. Une erreur du courtier
protégé ne bascule jamais vers le réseau natif.

Quand `ready` annonce `visibility_events` et `trim_hidden`, le bureau peut envoyer
`trim_hidden` avec l’identifiant de l’onglet masqué. La réponse `trim_result`
reprend `id` et `tab`. Le booléen `scheduled` indique si WebRender a accepté
la demande asynchrone. La quantité réellement rendue au système dépend du pilote
et de l’allocateur. Le moteur vérifie l’activité et la visibilité sur son propre
thread. Les vues partageant un compositeur doivent toutes être masquées.
La [politique de mémoire](../../docs/implementation/browser-runtime.md#mémoire-et-supervision)
est pilotée par le processus hôte.

Les workers annonçant `advanced_input` acceptent les boutons `primary`, `middle`,
`secondary`, `back`, `forward`, les modificateurs `ctrl/shift/alt/meta` et `key.repeat`.
`pointer_leave` distingue une sortie du viewport d’un déplacement ; les événements
`cursor` transmettent le curseur CSS au desktop. Les transitions sans cible liée
incluent les événements enter/leave des ancêtres. La capture hors viewport reste
incomplète dans le hit-test Servo. Le statut `media_status` remonte séparément les
sorties ouvertes, avertissements et erreurs ; il ne transforme pas un échec média
en échec de chargement de toute la page. `media_source` annonce le raccordement
MSE natif lorsqu'il est réellement disponible : profil Standard ou Équilibré, JavaScript,
bibliothèque locale vérifiée et plugins nécessaires. Les types MIME restent
filtrés selon les vrais décodeurs installés.

`open.body_base64` conserve les octets et charset originaux ; `html` transporte une
chaîne déjà Unicode avec UTF-8 explicite. Ils sont exclusifs. Le bundle mémoire et
les ressources de courtier restent limités à 2 Mio par corps ; ces plafonds de
courtier ne s’appliquent pas au transport natif Standard. Un bundle mémoire reste
utile pour les tests déterministes du vrai moteur.

Le laboratoire `local:true` est réservé à `https://genez.local/welcome` sans bundle
externe. Il reste hors réseau, y compris en Standard. Les processus locaux et
natifs ne sont pas mélangés ; passer du laboratoire au réseau ouvre un autre worker.

Les paramètres cookies/JavaScript/stockage sont appliqués aux préférences natives.
Le desktop fournit un canal Unix privé pour les cookies HTTP, WebSocket et DOM.
Le parent applique la politique du profil et isole les routes. Pour une route
configurée, il transmet au moteur un descripteur TCP déjà connecté. Le message
de démarrage confirme la présence du service et le mode de routage avant
l’ouverture du document. Le moteur autonome sans canal garde son magasin en RAM. `SiteDataManager` inspecte/purge Local/Session sans
transmettre clés, valeurs ou tailles. L’analyse Standard observe les requêtes,
sans prétendre mesurer les réponses et leurs volumes. L’inventaire HTML initial
et les mesures du courtier restent disponibles dans les profils protégés.

Les sources de quinze crates modifiées sont conservées avec leurs licences, leur
[provenance et description](vendor/README.md) et un patch reproductible. Le domaine
et l’application ne dépendent pas directement de Servo ; leur frontière reste
`PagePort`. Watchdog et RSS supervisent le moteur, sans constituer une sandbox OS.

## Compilation

Pour installer le navigateur complet, suivez le [guide Ubuntu](../../docs/guide.md#préparer-la-machine).
La préparation du cache se fait avec `python3 scripts/prepare_browser.py`.
Les commandes Cargo de cette section servent au développement du moteur seul.

Rust 1.89 est le minimum de cet adaptateur, notamment pour ses dépendances
WebCrypto. La validation courante utilise Rust 1.99.1. Utiliser une toolchain
stable récente.
La compilation inclut des composants natifs et demande Clang/libclang, CMake,
Fontconfig, EGL/OpenGL et les bibliothèques de développement décrites dans le
[guide Linux officiel](https://book.servo.org/building/linux.html).
Le rendu logiciel hors écran nécessite aussi OSMesa.

```sh
cargo build --manifest-path engines/genez-servo/Cargo.toml --profile browser --locked
cargo test --manifest-path engines/genez-servo/Cargo.toml --no-default-features --locked
cargo test --manifest-path engines/genez-servo/Cargo.toml --profile browser --locked
python3 engines/genez-servo/smoke.py engines/genez-servo/target/browser/genez-servo
```

Pour construire puis installer le moteur, le desktop et la CLI optimisés aux
chemins habituels `debug/`, utiliser `sh scripts/build-browser.sh` depuis le dépôt.
Ce helper emploie les outils provisionnés hors ligne et deux tâches Cargo par
défaut (`GENEZ_BUILD_JOBS` réglable). Le profil `browser` optimise toutes les
dépendances à `opt-level=3`, sans LTO ; le profil de développement ne convient pas
aux mesures de vitesse. `--clean` déclenche le nettoyage après installation ; sans
cette option, les intermédiaires de compilation restent disponibles.

Le streaming adaptatif utilise la petite bibliothèque locale
[`native-mse`](media-backend/native-mse/), dérivée de GStreamer 1.28.2 sous LGPL.
Elle possède son propre SONAME et un marqueur ABI vérifié à l'ouverture. Le
helper compile aussi cette bibliothèque hors ligne. Sur une installation
initiale, provisionner ses headers Ubuntu épinglés avec
`sh engines/genez-servo/media-backend/native-mse/build-local.sh --test`.
Les compilations Cargo seules n'installent pas cette bibliothèque ; si elle
manque, `media_source` reste faux et les autres fonctions média sont conservées.

Le test d'intégration envoie HTML, feuille CSS et deux modules ES en mémoire,
vérifie les champs privés de classe, les promesses et `await` au niveau module,
le DOM modifié, CSS Grid, les styles calculés, `click`, les événements pointeur,
le refus des cookies/stockages, le blocage d'une ressource tierce, une capture
PNG 800×600, un redimensionnement 900×650 et deux onglets indépendants. Il
vérifie également la fermeture propre du processus et sauvegarde la capture
dans `/tmp/genez-servo-standards.png`. Il ne simule aucun résultat du moteur.

Le test [`css_composition_smoke.py`](tests/css_composition_smoke.py) vérifie
les pixels des masques alpha, des bordures évidées et des polygones. Il mesure
aussi la hauteur des cartes, la coupure des titres et la zone défilable lors
des changements de style. Il exerce `:has()` après insertion, changement de
classe et suppression. La page et les images sont produites en mémoire.
Avec le [moteur de développement](../../docs/guide.md) déjà compilé, lancer

```sh
LD_LIBRARY_PATH=.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu \
python3 -B engines/genez-servo/tests/css_composition_smoke.py \
  .tooling/dev-engine/debug/genez-servo
```

Le test [`gradient_overflow_smoke.py`](tests/gradient_overflow_smoke.py) rend
un dégradé conique en Oklab et des dégradés linéaire, radial et conique de
1 100 couleurs. Il compare les pixels avant et après rotation, y compris au
passage d’une ligne de texture à la suivante. Il fonctionne sans réseau avec
le même moteur et les mêmes options que le test suivant.

Le test [`glyph_overflow_smoke.py`](tests/glyph_overflow_smoke.py) mesure les
pixels des glyphes qui dépassent les métriques de la police et vérifie que les
découpes CSS restent respectées. Il utilise le [moteur de développement](../../docs/guide.md)
et une police de test locale. Ajouter `--renderer auto` pour tester le GPU disponible.

```sh
LD_LIBRARY_PATH=.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu \
python3 -B engines/genez-servo/tests/glyph_overflow_smoke.py \
  .tooling/dev-engine/debug/genez-servo
```

Le test natif [`text_controls_smoke.py`](tests/text_controls_smoke.py) vérifie les
champs éditables contre des lignes de texte de référence, les dimensions `rows`,
les mutations de `rows`/`cols`, les unités `lh`/`rlh` et les changements de
police/interligne. Il conserve un cas
réduit du textarea Google moderne et compare les pixels RAW/différentiels :

```sh
GENEZ_AUDIO_SINK=fakesink \
LD_LIBRARY_PATH=.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu \
python3 -B engines/genez-servo/tests/text_controls_smoke.py \
  .tooling/servo-target/debug/genez-servo --output /tmp/genez-text-controls
```

Pour la session de développement courante, la toolchain se trouve dans
`.tooling/rust`, le cache partagé dans `.tooling/cargo-home`, les dépendances
Ubuntu extraites sans installation système dans `.tooling/servo-sysroot`, et
les objets compilés dans `.tooling/servo-target`. Ces chemins persistent après
un redémarrage et sont exclus du contrôle de version. Le helper résout les
chemins depuis le dépôt et utilise ce cache hors ligne. `GENEZ_TOOLING`,
`GENEZ_SERVO_SYSROOT`, `GENEZ_SERVO_TARGET_DIR`, `GENEZ_SERVO_CARGO_HOME`,
`MOZJS_ARCHIVE` et
`LIBCLANG_PATH` permettent de les adapter.
Le runtime est compilé avec `bundled`, `webcrypto` et `js_jit`. La feature locale
`native-media`, active par défaut, sélectionne `servo/media-native-gstreamer`
et le backend Rust [`media-backend`](media-backend/src/lib.rs), qui charge l’ABI
C GStreamer du système avec `libloading`. Aucun header GStreamer ni interpréteur
Python n’est nécessaire au navigateur ; les bibliothèques/plugins de lecture
restent des dépendances runtime. La feature locale `webgl`, active par défaut,
compile WebGL 1/2 avec le traducteur ANGLE ; WebGPU reste absent. La création des
contextes dépend du pilote réellement disponible, à vérifier par les tests de
pixels. Les canaux internes
Servo utilisent la feature officielle `ipc-channel/force-inprocess` ; la
frontière entre processus est le protocole de commandes JSONL et de paquets
image binaires de Genez.

Les commandes suivantes réutilisent les dépendances provisionnées de cette
session, sans installation système :

```sh
sh engines/genez-servo/dev-local.sh check
sh engines/genez-servo/dev-local.sh build --profile browser
sh engines/genez-servo/dev-local.sh clippy --profile browser --all-targets -- -D warnings
sh engines/genez-servo/dev-local.sh test
# Réutilise les dépendances du moteur optimisé ; couvre aussi les tests du writer.
sh engines/genez-servo/dev-local.sh test-runtime --profile browser -- --test-threads=1
# Les helpers smoke/run utilisent le chemin debug/ installé par build-browser.sh.
sh engines/genez-servo/dev-local.sh smoke .tooling/validation/servo-standards.png
sh engines/genez-servo/dev-local.sh run
```

La [préparation](../../scripts/prepare_browser.py) vérifie l’archive
`mozjs-sys-v153.3.0-1` de Servo et alimente le cache Cargo. La compilation
hors ligne vérifie à nouveau l’archive avant de lancer les scripts Cargo.
Sur un clone, les bibliothèques de développement viennent du système.
Les environnements disposant déjà de Fontconfig dans le sysroot peuvent
réutiliser leurs fichiers `.pc` avec Clang 21. Le chemin partagé pour la
bibliothèque MSE reste `.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu`.

## Protocole JSONL et frames binaires

Chaque commande possède un `id` choisi par l'hôte. Les résultats asynchrones
`evaluation`, `screenshot` et `frame_raw` conservent cet identifiant. Pour une inspection,
attendre un état DOM approprié ou une frame ; ne pas supposer que
`LoadStatus::Complete` arrivera pour toute page. Garder stdin ouvert tant que
des résultats sont attendus ; EOF ferme le processus.

```json
{"id":1,"command":"open","tab":1,"url":"https://fixture.test/","html":"<h1 id=title>Bonjour</h1>","resources":[],"width":800,"height":600}
{"id":2,"command":"evaluate","tab":1,"script":"getComputedStyle(document.querySelector('#title')).fontSize"}
{"id":3,"command":"resize","tab":1,"width":1024,"height":768}
{"id":4,"command":"pointer","tab":1,"x":40,"y":40,"action":"down"}
{"id":5,"command":"pointer","tab":1,"x":40,"y":40,"action":"up"}
{"id":6,"command":"text","tab":1,"text":"café Rust 2026 ⚡"}
{"id":7,"command":"key","tab":1,"key":"Enter","down":true}
{"id":8,"command":"key","tab":1,"key":"Enter","down":false}
{"id":9,"command":"screenshot","tab":1}
{"id":10,"command":"close","tab":1}
{"id":11,"command":"shutdown"}
```

`resources` contient des objets `{url, content_type, body}`. Les corps du bundle sont des
chaînes UTF-8. Le document principal accepte à la place de `html` le champ
optionnel `body_base64` ; `html` vaut par défaut la chaîne vide. Les réponses du broker transportent aussi les images et polices
binaires en base64. `pointer` gère le bouton gauche ; `key` transmet la clé DOM sans
modificateurs ni IME pour l'instant. `text {tab,text}` transmet chaque caractère
Unicode par des événements clavier natifs Down/Up, sans construire de source
JavaScript. Le lot entier est validé avant le premier événement : au maximum
8 192 octets et 4 096 valeurs scalaires Unicode. Un lot excessif est refusé sans
insertion partielle ; l’acquittement `accepted` ne répète pas son contenu.
La composition IME n’est pas fournie par cette commande.
`focus {tab, focused}` propage le focus natif si `ready.focus_events` est vrai.
L’acquittement `accepted` signifie que la commande a été remise au moteur,
sans garantir que l’événement DOM ou son gestionnaire aient déjà terminé.
`screenshot` renvoie un PNG en base64, sans
écriture de fichier imposée au moteur. Avec `live: true`, il lit directement la
frame peinte via `RenderingContext::read_to_image`. Sans ce champ, l’API de capture
stable de Servo attend la fin des chargements. Servo 0.7 peut laisser
`LoadStatus::Complete` en attente pour un cadre bloqué par CSP ; cela ne bloque
pas les frames ni la capture live. Un cadre refusé reçoit une réponse synthétique
403 vide, sans réseau ni contenu exécutable. `evaluation.value` conserve la
représentation typée de `Servo::JSValue`, par exemple `{"String":"32px"}`.

Pour l’affichage interactif, si `ready.raw_frames` vaut `true`, l’hôte envoie :

```json
{"id":12,"command":"snapshot_raw","tab":1}
```

Le writer renvoie un en-tête JSON suivi d’un seul saut de ligne :

```json
{"event":"frame_raw","id":12,"tab":1,"width":800,"height":600,"byte_len":1920000,"format":"rgba8"}
```

Les **1 920 000 octets suivants** sont les pixels RGBA8 non prémultipliés,
origine en haut à gauche, lignes contiguës de `width * 4` octets. Aucun saut de
ligne ni autre séparateur ne suit le payload ; l’en-tête du prochain événement
commence immédiatement après son dernier octet. Un lecteur doit valider les
dimensions et lire exactement `byte_len` octets avant de reprendre JSONL. Les
pixels peuvent contenir n’importe quel octet, y compris LF et NUL. Dimensions
brutes maximales : 4 096 par côté, 8 388 608 pixels et 32 Mio ; `byte_len` doit égaler
`width * height * 4`. La commande `screenshot` reste entièrement JSONL/PNG,
y compris pour un client qui ignore les nouvelles capacités de `ready`.

Si `ready.delta_frames` vaut `true`, le desktop préfère `snapshot_delta` :

```json
{"id":13,"command":"snapshot_delta","tab":1,"base_id":null}
```

La réponse `frame_delta` conserve `id` et `tab`, et ajoute `frame_id` (identité
croissante produite par le worker), `base_id`, `rects`, `width`, `height`,
`byte_len` et `format:"rgba8"`. Le payload binaire concatène les lignes RGBA de
chaque rectangle `{x,y,width,height}`, dans l'ordre indiqué. Les 16 rectangles
au maximum doivent être positifs, disjoints et contenus dans l'image ; leur
somme d'octets doit égaler `byte_len`. Les limites de dimensions et de mémoire
restent celles du RAW complet.

Le client fournit le `frame_id` de sa dernière réponse valide comme `base_id`
suivante. Une base absente, périmée ou invalidée produit `base_id:null` avec un
rectangle couvrant toute l'image. Navigation, redimensionnement et changements
de visibilité invalident la base native. Une image inchangée peut envoyer zéro
rectangle et zéro octet, tout en avançant `frame_id`. Une scène dense ou trop
fragmentée utilise aussi l'image complète. Les pixels, y compris leur alpha,
restent exacts ; aucune compression avec perte n'intervient.

Si `ready.scroll_bands` vaut `true`, le bureau peut fournir à `snapshot_delta` un déplacement vertical prévu en pixels entiers via `scroll_y`. Servo affine la prévision à partir des positions de la racine aux deux peintures. Plusieurs gestes peuvent être regroupés ou un cran peut s'étaler sur plusieurs images. Après comparaison intégrale des pixels conservés, la réponse peut contenir un `scroll_y` différent de la prévision. Utiliser **la valeur reçue** pour décaler les pixels de la base valide, puis appliquer le rectangle de pleine largeur et de hauteur `abs(scroll_y)`, au maximum la moitié de la hauteur. Une valeur positive déplace le contenu vers le haut et expose une bande en bas. Une valeur négative expose une bande en haut. Sans demande explicite, le moteur conserve les mises à jour ordinaires.

Si `ready.scroll_patches` vaut aussi `true`, le bureau peut joindre `"scroll_patches":true` à cette demande. En cas de réponse avec translation, le premier rectangle reste exactement la bande découverte. Les éventuels rectangles suivants corrigent les éléments fixes ou animés après translation, dans les coordonnées de la nouvelle image. Les 16 rectangles maximum doivent tenir dans le viewport, sans recouvrement, avec une longueur RGBA cumulée égale à `byte_len`. Sans cette option, toute différence dans les pixels conservés empêche la translation.

Sur les pages avec deux barres latérales, le moteur peut comparer séparément les moitiés gauche et droite. Trois lignes au maximum guident le choix du découpage. Chaque pixel conservé est ensuite vérifié ou remplacé par le contenu d’un rectangle. Si les corrections dépassent le budget de la trame, le moteur essaie le découpage ordinaire. Le [banc de défilement](tests/scroll_patches_bench.py) avec `--both --require-split` contrôle les deux sens et compare chaque image à sa référence RGBA brute.

Si `ready.dom_wheel` vaut `true`, la commande `wheel` reçoit `tab`, `x`, `y`, `dx` et `dy`. Les deltas sont exprimés en pixels DOM. L’annulation par le document empêche le défilement par défaut. La commande `scroll` reste disponible pour les déplacements programmatiques.

Si `ready.smooth_wheel` vaut `true`, le bureau peut ajouter `"smooth":true` à `wheel` pour les crans de molette. Le document reçoit le delta d’origine et peut toujours annuler l’événement. Après autorisation, Servo applique au moins la moitié du déplacement dès la première image. Il répartit le reste, limité à 48 pixels de périphérique, sur 50 ms au rythme des présentations. Un cran dans le même sens termine le précédent sur le même élément. Une inversion annule la distance restante. Chaque trajectoire reste attachée au conteneur ciblé. Le pavé tactile, les deltas fractionnaires, les modes de réduction des animations et de performance conservent le déplacement direct, qui reste le comportement par défaut du protocole.

Avec `GENEZ_RENDER_TRACE=1`, le champ facultatif `timings` contient dans l’ordre les microsecondes de peinture, de lecture GL ou de copie GPU, d’encodage, le nombre d’octets lus ou copiés et les microsecondes des rappels du pilote d’animation depuis la capture précédente. La durée des rappels ne mesure pas l’exécution JavaScript complète.

Le cache de lecture native recycle au plus deux tampons et 32 Mio de capacités
libres. Le writer et l'historique partagent les pixels immuables ; seule leur
dernière libération autorise leur recyclage. Côté hôte, les mises à jour sont
validées avant application et la preuve de référence de texture lie aussi
l'allocation exacte, pour éviter une collision de révision entre onglets.

Le test réel du pipe compare la reconstruction aux captures RAW pixel par pixel :

```sh
GENEZ_AUDIO_SINK=fakesink \
LD_LIBRARY_PATH=.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu \
python3 -B engines/genez-servo/tests/delta_smoke.py \
  .tooling/servo-target/debug/genez-servo --output /tmp/genez-delta.json
```

Le scénario suivant compare les déplacements directs et interpolés à 60 Hz en rendu logiciel avec un worker de développement. Il relève les lignes réellement affichées, le saut maximal et les octets transmis, puis vérifie l’annulation DOM, une rafale fractionnaire et un conteneur imbriqué avec horloge externe. Ces mesures sur document local ne prédisent pas la cadence d’un GPU physique.

```sh
GENEZ_AUDIO_SINK=fakesink \
LD_LIBRARY_PATH=.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu \
python3 -B engines/genez-servo/tests/wheel_motion_smoke.py \
  .tooling/servo-target/debug/genez-servo
```

Un writer séparé possède stdout et écrit chaque en-tête/payload sans
interleaving. Son canal retient un paquet ; la file différée est bornée à
128 événements et environ 64 Mio. Quand un résultat de commande ne peut plus
être transmis, le propriétaire Servo continue de traiter sa boucle native mais
suspend l’admission des commandes. Une notification de frame ou de la
télémétrie seule ne bloque pas l’admission de la capture qui acquittera cette
invalidation. Cinq secondes sans progression du writer terminent le worker
explicitement. Une seule invalidation est émise par onglet jusqu’à sa prochaine
peinture ; les notifications sont aussi coalescées dans la sortie différée.
La télémétrie peut être écartée sous pression, sans supprimer les acquittements
ou résultats de capture. Le verrou stdout est libéré entre les paquets.

Les événements couvrent disponibilité, acceptation, navigation, titre, chargement,
frame, ressources, console, résultats, fermeture et erreurs. Limites : 16 onglets,
8 Mio par ligne JSONL, 2 Mio par ressource, 6 Mio par bundle, 128 ressources et
8 388 608 pixels par surface. La file interne d’événements est bornée à 2 048 ;
les notifications de frame et les diagnostics ne remplacent pas les résultats
de commande en attente.

## Mode broker et entrées temps réel

Le navigateur démarre `genez-servo --broker-worker` avec `GENEZ_SERVO_SETTINGS`
contenant la configuration JSON, limitée à 16 Kio. Cette configuration n’est pas
placée dans les arguments du processus ni dans un fichier temporaire. Sans cette
variable, le profil Standard est utilisé. La configuration d’un `open.settings`
doit avoir le même User-Agent que celui du processus.

```json
{"id":1,"command":"open","tab":1,"url":"https://fixture.test/","html":"<link rel=stylesheet href=/theme.css><p>Bonjour</p>","brokered":true,"local":false,"headers":[["Content-Type","text/html; charset=utf-8"]]}
{"event":"resource_request","tab":1,"request":2,"url":"https://fixture.test/theme.css","kind":"Style","method":"GET","headers":[]}
{"id":2,"command":"resource_response","tab":1,"request":2,"status":200,"url":"https://fixture.test/assets/theme.css","headers":[["Content-Type","text/css"]],"body_base64":"cHtjb2xvcjpyZWR9","error":null}
{"id":3,"command":"scroll","tab":1,"x":100,"y":200,"dx":0,"dy":120}
{"id":4,"command":"screenshot","tab":1,"live":true}
{"id":5,"command":"ping"}
{"event":"pong","id":5}
```

`resource_request.headers` transporte les en-têtes natifs calculés, notamment
Origin et les demandes de preflight. `resource_response.error` annule la demande. Les statuts 3xx restent des réponses de redirection : Servo applique
ses règles natives et chaque requête suivante est réévaluée par le broker. Les réponses ne possèdent pas d’acquittement `accepted` ; elles produisent
un événement d’audit `resource` ou une erreur corrélée à leur identifiant.
`navigation_requested {tab,url}` retourne au navigateur les navigations GET du
cadre principal, y compris les URL encodées par les formulaires, sans télécharger
le document dans l’ancien worker. POST et toute autre méthode principale sont
refusés avant cet événement. Les cadres
internes ne produisent jamais cet événement. L’API publique `NavigationRequest`
ne distingue pas ces deux cas dans Servo 0.7 ; la décision est donc prise à la
frontière `load_web_resource`, qui expose `is_for_main_frame`. Les changements de
fragment du document courant restent internes. Les autres schémas et les URL
avec identifiants sont refusés. `scroll` utilise l’API de défilement réelle de Servo.

Le test suivant emploie un faux broker de transport et le véritable runtime Servo :

```sh
LD_LIBRARY_PATH="$PWD/.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu" \
  python3 engines/genez-servo/tests/broker_smoke.py \
  .tooling/servo-target/debug/genez-servo .tooling/validation/servo-broker.png
```

Il vérifie notamment PNG binaire, modules ES/TLA, base CSS après redirection,
intersection des CSP, refus MIME/nosniff, navigation et fragment, capture live,
défilement, limite de 64 demandes, expiration à 15 secondes et laboratoire local
LockedDown. Il ne remplace pas les tests d’intégration du navigateur et du broker HTTP.

Le scénario de formulaires exerce 18 cas dans le véritable moteur :

```sh
LD_LIBRARY_PATH="$PWD/.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu" \
  python3 engines/genez-servo/tests/forms_smoke.py \
  .tooling/servo-target/debug/genez-servo
```

Il vérifie recherche GET Unicode, changement de domaine et liste de blocage,
refus des POST vers l’URL courante ou une autre URL, `preventDefault`, action du
bouton, CSP `form-action` imposé et Report-Only, intersection des CSP et sandbox
serveur, isolation des cadres et montée native de HTTP vers HTTPS. Le lot de
texte Unicode et Entrée sont envoyés par le protocole natif ; les deux budgets
de texte sont testés avec vérification de l’absence d’insertion partielle.
La soumission par pointeur fonctionne aussi avec JavaScript désactivé. Le faux
broker refuse toute requête de ressource : une navigation réussie doit revenir
au navigateur par `navigation_requested`. Deux documents reçus en octets
Windows-1252, avec charset HTTP ou détection par `meta`, vérifient l’affichage
Unicode et la conservation de l’encodage de recherche legacy.

## Vérification locale de WebSocket

Avec un moteur de développement compilé, Python 3 et OpenSSL 3, exécuter depuis la racine
du dépôt la commande suivante.

```sh
python3 -B engines/genez-servo/tests/websocket_smoke.py .tooling/servo-target/debug/genez-servo
```

Les serveurs écoutent sur la boucle locale. Une autorité temporaire est injectée uniquement
dans le processus de test TLS. Le scénario vérifie le certificat, le nom d’hôte, les cookies,
les sous-protocoles, les trames binaires et texte, la saturation, les délais, CSP, la navigation
et les workers. Le code 77 indique que l’environnement interdit les sockets locales.
Le test Rust `profile_proxy_route_in_real_servo_fails_closed` complète ces contrôles côté
navigateur avec le service de site et un proxy HTTP CONNECT éphémère.

Pour contrôler une installation de production, indiquer le chemin de `genez-inspect` livré
avec le moteur. Ce scénario vérifie le confinement Linux, l’envoi du cookie de profil, les
messages dans les deux sens et la réponse à la fermeture.

```sh
python3 -B engines/genez-servo/tests/websocket_smoke.py --production target/browser/genez-inspect
```

## Correctif réseau natif et stockage

Le correctif `vendor/servo-net` déplace l’interception au niveau du transport
HTTP, après la construction d’Origin et avant toute connexion. Cela conserve
le parcours natif CSP, Fetch, CORS, preflight, filtres de réponse et redirections.
L’absence de réponse d’interception ferme la requête ; aucun chemin ne revient
au réseau direct. Ce correctif et ceux de confidentialité sont reliés par
`[patch.crates-io]`, sans modifier le cache Cargo global.

Le scénario natif suivant exerce les politiques de lecture et stockage :

```sh
LD_LIBRARY_PATH="$PWD/.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu" \
  python3 engines/genez-servo/tests/privacy_smoke.py \
  .tooling/servo-target/debug/genez-servo
```

Les commandes `inspect_storage {tab}` et `clear_storage {tab}` émettent
`storage {tab,sites:[{site,local,session}],cleared}`. Le résultat de purge
`cleared: true` est émis après les messages natifs de suppression et de lecture ;
le navigateur attend cet acquittement avant de terminer l’état d’effacement.
En Standard, chaque processus appartient à un onglet et survit à ses navigations et rechargements ; fermeture, purge ou changement de paramètres termine ce profil mémoire. Dans les profils protégés, sa durée reste celle de la page. Le protocole bas niveau permet encore
plusieurs onglets par processus : dans ce cas explicite, la purge affecte tous
les sites du profil isolé de ce processus.

## Limites de compatibilité

Servo reste un moteur en développement. Standard utilise son transport natif,
avec corps POST, Fetch/XHR, formulaires, cadres, workers et WebSocket ; les profils
protégés conservent leur courtier limité aux lectures GET/HEAD et prévols OPTIONS.
Ces capacités ne valent pas conformité complète ni validation de tous les sites.

Le stockage Web reste temporaire par onglet. Les cookies du desktop sont partagés
au sein d’un profil et d’une route, avec une conservation selon le choix du profil.
IndexedDB reste désactivée faute de transactions complètes.
SameSite/partitionnement demandent encore une validation et des corrections.
Permissions et presse-papiers/IME restent incomplets. La lecture HTML audio/vidéo
et Web Audio utilise les codecs et la sortie GStreamer installés. Capture, WebRTC,
routage MediaStream, `createMediaElementSource`, Media Source Extensions et DRM/EME
restent hors de cet adaptateur. WebGL 1/2 sont compilés ; WebGPU reste absent. Les médias
restent refusés dans les profils protégés. Le [guide audio](../../docs/audio.md)
décrit le spool anonyme de 128 Mio, le PCM borné à environ 40 ms, les sorties
autorisées et les scénarios de validation sans périphérique physique.
Stop est une tentative `window.stop()`, que la page peut remplacer.

Le test [standard_memory_smoke.py](tests/standard_memory_smoke.py) utilise le vrai
moteur sans socket : cookies HTTP/DOM et HttpOnly, stockage, POST, historique,
workers Blob, frames, CSP serveur, JavaScript désactivé et laboratoire hors réseau.
[standard_network_smoke.py](tests/standard_network_smoke.py) fournit les parcours
HTTP et WebSocket réels sur serveur local ; un environnement interdisant les
sockets produit un SKIP explicite de code 77, jamais un succès fictif.

Dans un onglet natif, le parent signale le franchissement de 512 Mio de mémoire
résidente par le champ facultatif `compact_history` du prochain `ping`. Servo
réduit alors la rétention des documents inactifs jusqu’à la fermeture du
processus. Le changement prend effet au prochain traitement de l’historique.
Les adresses restent disponibles. Un retour peut recharger la page et perdre
les saisies non enregistrées. Une soumission POST évincée ne peut pas être
réexpédiée automatiquement par Précédent ou Suivant.

Le [test de navigation locale](tests/history_pressure_smoke.py) envoie ce
signal au processus de développement sur deux pages sans cache HTTP.

```sh
python3 -B engines/genez-servo/tests/history_pressure_smoke.py .tooling/servo-target/debug/genez-servo
```

Les six crates vendored sous MPL-2.0 sont reliées par `[patch.crates-io]`.
[upstream.json](vendor/upstream.json) conserve version, checksum de crate,
révision Git et chemin amont ; [la licence MPL-2.0](vendor/LICENSE-MPL-2.0) et
les sources modifiées restent dans le dépôt. Le cache Cargo global n’est pas
modifié par ces patches.

Le chemin de présentation desktop négocie les paquets RGBA différentiels et
conserve le RAW complet pour les anciens workers. `GENEZ_REFRESH_RATE_HZ` règle
la cible entre 24 et 240 Hz, avec 60 Hz par défaut ; cette cible n'est pas une
garantie de cadence réelle. Les notifications du moteur invalident la frame
sans la peindre deux fois ; la capture effectue la peinture et le readback à la
demande. L’inversion verticale des pixels se fait en place. Les exports PNG
conservent leur compression et leur représentation base64 séparées.

`GENEZ_SERVO_RENDERER=auto`, valeur par défaut, essaie l’adaptateur par défaut,
puis l’adaptateur haute performance si le premier ne peut pas être initialisé,
puis le logiciel. `software` impose le constructeur logiciel ;
le parent définit aussi `LIBGL_ALWAYS_SOFTWARE=1` avant le lancement pour que
le choix soit effectif dès l’initialisation EGL. En mode auto, un EGL qui utilise
llvmpipe reste annoncé `renderer_backend:"software"`. Le nom OpenGL réel est
conservé dans `renderer` ; le simple choix d’un adaptateur ne prouve pas une
accélération matérielle. La connexion surfaceless peut fonctionner sans serveur
X11/Wayland. Les pixels passent encore par la mémoire CPU avant la texture egui ;
ce chemin n’est pas une composition GPU partagée sans copie. Un pilote monotone
natif cadence les notifications de rafraîchissement à cette cible pour les animations
CSS et `requestAnimationFrame`, sans injection de minuteurs dans la page.
`ready.web_animations` reste faux : les stubs `Element.animate` de Servo 0.7 ne
lancent pas d’animation et n’exposent pas toutes les méthodes/propriétés requises.
La préférence correspondante reste donc désactivée. Les variables
de session graphique/audio nécessaires sont transmises au worker par une liste
explicite, après effacement de son environnement. Voir
[les mesures et leurs limites](../../docs/performance.md).

Sources : [API d’intégration](https://doc.servo.org/servo/),
[WebView et captures](https://doc.servo.org/servo/struct.WebView.html),
[interception ressources](https://doc.servo.org/servo/trait.WebViewDelegate.html),
[rendu logiciel](https://doc.servo.org/servo/struct.SoftwareRenderingContext.html).
