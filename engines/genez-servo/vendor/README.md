# Correctifs natifs Servo

Les sources locales incluent Servo 0.7.0, Stylo 0.22.0, Surfman 0.14.0 et WebRender 0.70.0.
Elles conservent leurs licences et mentions d’origine. [upstream.json](upstream.json) contient les
sommes des archives Cargo originales et leurs révisions Git. Le texte
de la licence figure dans [LICENSE-MPL-2.0](LICENSE-MPL-2.0).

[genez.patch](genez.patch) décrit les différences avec ces sources originales,
y compris le formatage des fichiers touchés. Les correctifs fonctionnels sont :

- [La restauration de navigation](servo-net/fetch/methods.rs) refuse de
  renvoyer un corps de requête ou une méthode autre que GET ou HEAD lors
  d’un retour à un document évincé. Le
  [test d’historique](../tests/history_pressure_smoke.py) vérifie que la
  soumission initiale atteint le serveur local une seule fois.
- [Le décodeur HTTP](servo-net/decoder.rs) traite les membres gzip et les
  trames Zstandard concaténés jusqu’à la fin du corps. Le calcul d’intersection
  traite les cadres sans boîte comme hors champ et masque les limites de la
  racine implicite pour les cibles interorigines. La boucle propriétaire du
  cadre synchronise le viewport visuel lors du redimensionnement.
  [Le test de compatibilité](../tests/web_compatibility_smoke.py) vérifie le
  décodage, le retrait du cadre et les requêtes simultanées sur la boucle locale.
- Le moteur suit les opérations Fetch en cours et les connexions WebSocket.
  Une vue masquée au repos peut demander une purge du cache WebRender quand
  toutes les vues du même compositeur sont masquées. Le thread propriétaire
  traite les libérations de textures à la réception de la notification
  WebRender, sans attendre la prochaine image.
- Le moteur active `:has()` dans Stylo. Lors des mutations du DOM, Servo suit
  les chemins d’ancêtres et de frères marqués par le sélecteur. Les chemins
  communs sont regroupés avant le calcul des styles.
- Pour les blocs en flux, la largeur résolue et `aspect-ratio` déterminent la
  hauteur automatique avant la résolution des hauteurs en pourcentage. Les
  contributions intrinsèques des éléments flexibles suivent [l’algorithme
  compatible avec le Web](https://drafts.csswg.org/css-flexbox-1/#intrinsic-main-sizes).
  Un premier élément sans texte peut fournir la ligne de base d’un bouton.
  Les sauts `br` rendus en bloc ne créent plus de ligne vide. Pour les textes
  simples de deux à six lignes, `text-wrap: balance` cherche la largeur de
  coupure dans les avances déjà calculées, avec une limite de 128 segments.
- [Les masques CSS](servo-layout/display_list/mask.rs) réutilisent le cache
  d’images. WebRender lit le canal alpha des textures RGBA et BGRA et garde
  le canal rouge pour les masques R8. Une image unique est positionnée et
  dimensionnée sans répétition. Seules les URL de même origine ou `data:`
  sont admises, avec contrôle du statut de l’image après chargement.
  Une image bloquée, absente ou en attente donne un masque transparent.
  Deux dégradés opaques de taille automatique couvrant des boîtes imbriquées
  peuvent être composés par découpage géométrique, notamment pour `exclude`.
  Les masques de luminance et les compositions arbitraires restent à couvrir.
- [Le découpage polygonal](servo-layout/display_list/polygon.rs) accepte
  de 3 à 32 sommets. Les textures R8 sont limitées à 1 024 × 1 024 pixels,
  128 entrées et 4 Mio de couverture par document. Une translation conserve
  la texture. Les entrées inutilisées sont libérées après soumission de la
  nouvelle liste d’affichage. Au-delà des limites, le découpage hérité reste actif.
- Pour le calcul du défilement, les enfants en position absolue utilisent
  l’origine de la boîte de remplissage. Les transformations opèrent dans le
  repère local de la bordure. Une mise en page partielle invalide les limites
  des ancêtres réutilisés. Le [test de composition CSS](../tests/css_composition_smoke.py)
  vérifie la géométrie et les pixels avant et après mutation.
- Stylo interprète les règles de taille `@container`, le raccourci `container` et
  les unités relatives au conteneur. Servo expose `CSSContainerRule` aux scripts.
  Les calculs de style lisent les dimensions de la boîte de contenu à partir
  de la dernière mise en page. Les branches observées sont revérifiées après
  la mise en page. Une variation sur un axe pertinent peut entraîner jusqu’à
  six passes supplémentaires pour les conteneurs imbriqués. Le
  [test de grille](../tests/container_query_smoke.py) couvre les changements
  de taille, les bordures, le remplissage et l’accès aux règles par JavaScript.
- En profil Standard, pour les pages HTML sans icône déclarée, Servo
  essaie `/favicon.ico` sur l’origine du document. Les changements dynamiques
  de lien et les retours du dessin SVG suivent la génération de la requête.
  Le [test des icônes](../tests/favicon_smoke.py) utilise des ressources en mémoire.
- Dans `servo-script`, les pressions et relâchements de boutons, les touches
  et la saisie par méthode d’entrée passent par la file native du document
  dès leur tâche d’entrée. Les mouvements et le défilement restent regroupés.
  Après les microtâches, si aucune mise à jour normale n’est prête, le moteur
  peut préparer le document modifié par un relâchement ou une saisie. Il
  vérifie à nouveau le document, exclut les vues bloquées ou suspendues et
  limite ce travail à une fois toutes les 8 ms par thread de script. Cette
  passe conserve les contrôles de mise en page et les observateurs sans
  avancer les animations ni déclencher `requestAnimationFrame`.
  [Le banc des entrées](../tests/input_dispatch_bench.py) vérifie l’ordre
  des événements et le résultat d’une modification différée dans les pixels.
- `webrender` conserve les données des instances dans six tampons persistants
  sur les pilotes NVIDIA Linux compatibles avec `GL_ARB_buffer_storage`.
  Trois zones par format totalisent au plus 480 Kio. Chaque zone est protégée
  par une barrière GPU vérifiée sans attente. Une zone indisponible, une donnée
  trop grande ou un échec du pilote réactive le transfert WebRender standard.
  Le moteur prépare quatre programmes graphiques liés au zoom du texte,
  aux masques et aux copies si le pilote gère la fusion à double source.
  Il évite les indications facultatives d’invalidation qui bloquaient ce pilote.
  [Le test autonome](../../../crates/genez-gpu/tests/instance_stream.rs) vérifie les limites
  d’écriture et les échecs de synchronisation avec une mémoire simulée.
- Dans WebRender, les six tables de données d’une image partagent la même
  session de transfert. Les tables sur une ligne envoient uniquement les blocs
  utilisés. La largeur physique des textures et l’adressage des shaders restent
  inchangés. Le moteur conserve les petites allocations encore utiles et libère
  celles qui restent inutilisées ou surdimensionnées pendant onze images.
  [Les tests des tables](../../../crates/genez-gpu/tests/frame_data.rs) vérifient
  les dimensions et cette politique de libération.
- Pour les dégradés CSS, `servo-layout` répartit les interpolations sur les
  intervalles en fonction de leur longueur. Il conserve les extrémités, y
  compris deux couleurs à la même position. Dans `webrender`, les grandes
  tables de couleurs et de positions peuvent occuper plusieurs lignes de
  texture. Le shader lit chaque couleur par son adresse linéaire et respecte
  la fin de la table. Les écritures ordinaires restent limitées à une ligne.
  Le [test de rendu](../tests/gradient_overflow_smoke.py) contrôle entre autres
  le mélange de deux couleurs situées de part et d’autre d’une limite de ligne.
- `stylo` reconnaît `backdrop-filter` et son alias `-webkit-backdrop-filter`.
  `servo-layout` transmet les fonctions CSS à WebRender avant de peindre le
  fond et le contenu de la boîte. Le filtre respecte les coins arrondis,
  les groupes d’opacité et les limites du document intégré. Les groupes
  d’isolation supplémentaires sont réservés aux arbres qui contiennent
  un filtre d’arrière-plan. Le [test des filtres](../tests/backdrop_filter_smoke.py)
  vérifie aussi le positionnement des descendants fixes et la mise à jour des
  pixels quand le contenu situé derrière la boîte change.
- La propriété héritée `-webkit-font-smoothing` choisit le mode de rendu des
  glyphes dans WebRender. Le [test de polices](../tests/variable_fonts_smoke.py)
  vérifie le lissage en niveaux de gris demandé par `antialiased`, le retour
  au comportement par défaut et les variations de graisse WOFF2.
- En Flexbox, l’alignement sur l’axe principal tient compte du sens du texte
  et des axes inversés. Le positionnement logique est converti en coordonnées
  physiques une seule fois, y compris pour un élément unique en `space-between`.
- Les [mesures de la fenêtre](../tests/viewport_metrics_smoke.py) restent
  cohérentes entre CSS, `screen` et `visualViewport` après redimensionnement et
  zoom. La surface de la page sert d’écran virtuel. Aucune coordonnée du
  moniteur physique n’est transmise. Les [requêtes de média](../tests/media_features_smoke.py)
  décrivent la sortie sRGB du navigateur et son mode d’affichage.
- Les [images adaptatives](../tests/responsive_images_smoke.py) conservent
  les descripteurs de `srcset` dans le DOM. La sélection des densités parcourt
  les candidats une fois et garde le premier en cas d’égalité. `picture` et
  `image-set()` partagent les mêmes types MIME pris en charge.
  Avec JavaScript actif, [`loading="lazy"`](../tests/lazy_images_smoke.py)
  reporte les images éloignées jusqu’à 600 pixels CSS de la zone visible.
  Le moteur vérifie leur position après la mise en page, avec le même calcul
  de géométrie que les observateurs d’intersection. Il retire les images
  détachées de la liste d’attente et réévalue les sources à la reprise.
- [`preload="none"`](../tests/media_preload_smoke.py) diffère la requête
  et la création du lecteur natif des médias en pause. `play()`, un changement
  de stratégie ou une lecture automatique éligible reprennent le chargement.
  Les sources MSE restent attachées immédiatement.
- La collection native [`document.all`](servo-script/dom/html/htmlallcollection.rs)
  réutilise le parcours des collections HTML. Seul cet objet reçoit le
  comportement [`HTMLAllCollection`](https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface)
  de SpiderMonkey. Une propriété absente reste distincte de cette collection
  lors d’une comparaison stricte. Les règles de visibilité du site restent
  applicables aux composants personnalisés.
- Pour les SVG intégrés à la page, `servo-script` transmet les valeurs calculées
  de `color`, `fill` et `stroke` de la racine à la copie privée que le moteur
  convertit en image. Les peintures `currentColor` des enfants peuvent ainsi
  hériter de la couleur du document. Pour les formes monochromes opaques
  sans peinture indépendante, WebRender applique la teinte pendant le dessin.
  Une transition de couleur réutilise donc la même image. Les dégradés, les
  couleurs multiples et les peintures translucides suivent le chemin complet,
  avec une nouvelle image si la couleur change même à géométrie constante.
  Le [test SVG](../tests/svg_colors_smoke.py) couvre les changements de couleur,
  les dégradés locaux, la transparence et l’intégrité du DOM de la page.
  Le moteur enregistre aussi les différences de peinture des descendants
  et la police des textes. Les modifications d’attributs et de styles
  invalident l’image concernée. Les identifiants de police restent propres à
  chaque arbre SVG. Une famille générique prend le relais quand la police
  demandée est absente. La [grille de régression](../tests/render_parity_smoke.py)
  vérifie ces cas, l’alignement Flexbox et la visibilité des composants.
- `servo-net` : interception d’un saut HTTP après les décisions natives de
  Fetch/CORS et la génération d’Origin, URL courante après redirection et
  réponses mémoire terminées. Le transport natif n’est utilisé qu’après un
  acquittement explicite `DoNotIntercept` de l’adaptateur ; une annulation ou
  un canal fermé conserve le refus. Le profil Standard donne cet acquittement,
  avec le transport HTTP, les redirections, les corps de requête et WebSocket
  natifs. Les profils filtrés restent servis par le courtier Genez. Le réglage
  des cookies contrôle leur lecture et écriture HTTP et DOM. Le module
  `servo-net/genez.rs` expose le service de site installé par le worker.
  HTTP, WebSocket, Cookie Store et les accès DOM consultent le magasin du
  parent. Pour une route configurée, les connecteurs attendent une socket
  transmise par ce service et propagent tout échec.
- `servo-net-traits` porte les reçus d’écriture et les crédits de réception
  entre `servo-script` et `servo-net`. Le [transport WebSocket](servo-net/websocket_loader/transport.rs)
  borne les files, lit pendant les écritures et termine la négociation de fermeture.
  Les fenêtres et les workers suivent leurs connexions dans `GlobalScope`.
  Le binding expose `extensions` et le DOM actualise `bufferedAmount` après écriture.
- `servo-config` : préférences natives indépendantes pour l’exécution JavaScript,
  les cookies et WebStorage, activées par défaut pour conserver le comportement
  amont. Les choix du profil sont appliqués à la création du processus.
  La préférence `genez_disable_history` limite l’historique du document.
  Le script remplace l’entrée courante lors de `pushState` et bloque la
  traversée tant que la suspension reste active.
- `servo-script` : application de ces préférences dans `Document.scripting_enabled`,
  les accesseurs de cookies et de stockage et `navigator.cookieEnabled`.
  Suspension des requêtes spéculatives pour les documents soumis à une CSP et dès la lecture d’une balise meta de politique par le préanalyseur. Le parseur principal garde la responsabilité des chargements autorisés.
  Vérification CSP `FormSubmission` avant la navigation d’un formulaire, en
  respectant l’action du bouton et la disposition Enforce/Report-Only des
  politiques. La soumission implicite par Entrée cherche le premier bouton
  de soumission associé, éléments `button` compris, et conserve sa valeur
  et son `formaction`. Les diagnostics de validation de formulaires et les
  impressions de débogage/GC utilisent stderr pour préserver stdout pour l’IPC.
  `performance.timeOrigin` est ancré dans l’époque Unix sans modifier les durées
  monotones. La fermeture d’un AudioContext suspend son rendu, mémorise son
  horloge puis arrête le thread ; le getter DOM renvoie ensuite cette valeur
  figée au lieu d’interroger un thread terminé. Les événements mouseenter/leave et pointerenter/leave incluent les ancêtres lorsqu’une entrée/sortie du viewport n’a pas de cible liée ; les transitions entre éléments conservent leur ancêtre commun.
  Les dimensions `rows` des textarea suivent la hauteur de ligne CSS (`lh`),
  au lieu de la taille de police (`em`). Leur éditeur et leur placeholder ne
  reçoivent plus le minimum de ligne réservé aux champs input mono-lignes.
  Les changements ou suppressions de `rows` et `cols` invalident localement
  leurs indications de taille, en conservant la priorité des dimensions CSS.
- `servo-script`, `servo-script-bindings` et `servo-config` : interfaces natives
  `MediaSource`, `SourceBuffer` et `SourceBufferList`, URL d'objet tracées et
  raccordement à `HTMLMediaElement` par URL ou `srcObject`. Les vues typées sont
  copiées selon leur offset et longueur après contrôle du quota ; un buffer
  détaché produit la séquence vide prévue par WebIDL. Les fins d'opération reviennent du backend réel par
  tâches tracées et générations d'attachement. Les URL restent soumises aux
  politiques CSP et à leur origine, avec un registre limité au document
  créateur. L'état HTML suit les données réellement disponibles, sans promotion
  systématique à `HAVE_ENOUGH_DATA`. La préférence reste désactivée par défaut ;
  l'adaptateur l'active en Standard lorsque le backend natif vérifié existe.
- `stylo` et `servo-layout` : la résolution de `line-height: normal` pour les
  unités `lh`/`rlh` utilise les mêmes métriques réelles de police que le texte
  en ligne, via le `FontContext` mis en cache. Les dépendances aux métriques
  sont déclarées pour le recalcul des styles ; aucune police ou hauteur
  arbitraire n'est imposée aux pages.
- `servo-layout` mesure les limites verticales des glyphes lors de la mise
  en forme du texte. WebRender peut ainsi peindre les lettres qui dépassent
  les métriques de la police en conservant la géométrie des lignes et les
  découpes CSS. Chaque fil de mise en page met en cache au plus 512 glyphes
  par police pour huit polices, sans retenir les polices en mémoire.
- `servo-storage` : ClientStorage temporaire en mémoire, refus des bases IDB
  sur disque dans ce mode, suppression du répertoire CacheStorage inutilisé,
  stockage temporaire SQLite imposé et vérifié en mémoire, effacement des
  hôtes sans domaine enregistrable.
- `servo` : inspection des sites de stockage avec repli sur l’hôte exact pour
  les adresses IP et les noms comme `localhost`, cohérente avec l’effacement.
  La feature locale `media-native-gstreamer` choisit le backend Rust GStreamer
  du projet ; elle est activée par la feature `native-media` de l’adaptateur.
  Les erreurs de dépendance ou de lecture ne sont pas remplacées par un lecteur
  factice. Voir [le guide audio](../../../docs/audio.md).
- `servo-paint` expose au contexte la région modifiée de WebRender. Seule une
  cible explicitement conservée peut éviter le nettoyage complet. Le premier
  dessin et tout changement de cible forcent un nouveau rendu.
- `servo-paint-api` gère les lignes GL réutilisables, la validité de la cible
  et la restauration du framebuffer après un dessin direct expérimental.
  Le constructeur hors écran essaie l’adaptateur par défaut puis la préférence
  haute performance si le premier échoue ou reste logiciel. Il restaure le
  contexte choisi après destruction des essais rejetés et expose le nom OpenGL
  réel. Les lignes sont remises à l’endroit sans copie complète du tampon. Le constructeur
  logiciel amont reste disponible pour le repli et les diagnostics. Les messages
  d’échec de contexte utilisent stderr afin de préserver stdout pour le protocole
  binaire, notamment lorsqu’un essai matériel précède un repli logiciel réussi.

Le profil Standard laisse Servo interpréter les politiques du site et charger
les pages avec sa pile réseau native. Aucun CSP Genez n’est ajouté à ces
réponses. Un processus et son WebView sont conservés par onglet pendant les
navigations, les rechargements et les parcours de l’historique ; les cookies,
`localStorage` et `sessionStorage` restent en mémoire dans ce contexte. Ils ne
sont pas partagés entre les processus d’onglets et sont perdus à leur fermeture,
à la purge, à un changement de configuration ou à un arrêt du moteur.
L’arrêt du chargement conserve le contexte et tente `window.stop()` ; ce point
reste une action JavaScript susceptible d’être remplacée par la page.

Les profils Strict et Verrouillé conservent leurs règles restrictives et les
réponses contrôlées par le courtier. Leur raccordement autorise seulement les
formulaires GET HTTP(S) ; les autres méthodes sont refusées sans convertir un
POST en GET. Les politiques CSP serveur restent appliquées dans les deux modes.
Le contrôle JavaScript passe par une préférence native, même lorsque Standard
n’impose aucun CSP supplémentaire.

IndexedDB reste désactivé : le backend amont ne garantit pas encore l’atomicité
et le rollback d’une transaction logique entre ses lots SQL. Un simple URI
SQLite en mémoire ne corrigerait pas ce défaut. La prise en charge de SameSite
dans le stockage de cookies amont reste également partielle ; la conservation
des attributs ne constitue pas une preuve de conformité complète.

Le protocole `text` de l’adaptateur envoie du texte par événements clavier natifs,
sans modifier les bindings DOM et sans injection JavaScript. Les limites de
8 192 octets et 4 096 valeurs scalaires Unicode sont vérifiées avant toute saisie.
L’inspection du stockage transmet sa présence et n’envoie ni clés ni valeurs ;
l’effacement est suivi d’une lecture native avant acquittement. Les observations
du réseau Standard décrivent une délégation : elles ne mesurent pas les réponses
ni leurs volumes et ne donnent pas accès aux valeurs des cookies HTTP.

Pour régénérer le patch après modification des sources natives :

```sh
python3 engines/genez-servo/vendor_patch.py --write
python3 engines/genez-servo/vendor_patch.py --check
```

Le script n’utilise ni réseau ni compilation. Il vérifie le SHA-256 des quinze
archives Cargo dans `.tooling/cargo-home` (ou `--cargo-home`), produit un diff
unifié déterministe, l’applique dans un répertoire temporaire puis compare les
2 674 fichiers reconstruits aux sources locales, octet par octet. `patch` et
Python 3 sont nécessaires. Les répertoires temporaires sont supprimés après la
vérification.

Ces dépendances locales produisent des avertissements déjà présents dans
les sources amont, auparavant masqués par Cargo pour les dépendances du
registre. Les vérifications Clippy de Genez restent exécutées avec
`-D warnings`.
