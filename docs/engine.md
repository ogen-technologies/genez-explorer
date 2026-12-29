# Cœur Web et modes de navigation

Le desktop utilise Servo 0.7.0, SpiderMonkey et WebRender. Il démarre en **Standard**, avec réseau natif, JavaScript, cookies selon la politique du profil et stockage Web temporaire. `--internal` sélectionne explicitement le laboratoire Rust DOM/CSS/Taffy/Boa ; aucun moteur manquant n’entraîne de remplacement silencieux au démarrage normal.

Le [diagnostic des cadres tiers](implementation/embedded-frames.md) décrit les problèmes de visibilité qui peuvent laisser un formulaire vide, les essais locaux et le plan de correction pour les widgets intégrés.

Le [diagnostic de SoundCloud, de Spotify et du profil Équilibré](implementation/web-compatibility.md) compare les parcours publics et les deux transports. Il fournit des scénarios locaux pour le retrait d’un cadre, les lectures simultanées et les réponses tardives.

Le [diagnostic des pages interactives](implementation/interactive-sites.md) documente les comparaisons publiques, les essais locaux de dialogues et la reprise après une pause JavaScript. La commande `genez-inspect --servo --size 1024x680 --wait-ms 6000 --web-health https://github.com/rust-lang/rust` rapporte des compteurs bornés sur les styles, les images et les dialogues du document principal. Les résultats proviennent de la page et ne constituent pas une preuve de réussite réseau.

## Transport natif en Standard et Équilibré

En Équilibré, les formulaires, les requêtes applicatives et les médias utilisent le transport natif. Le moteur applique les domaines bloqués et la règle HTTPS si elle est activée. Le service de site vérifie aussi l’hôte avant la connexion. Les réglages initiaux activent DNT, GPC, les cookies de session et le stockage Web temporaire.

`Browser` ouvre directement une page native sans téléchargement ni parsing initial dans le parent. Servo charge le document et ses ressources avec sa pile HTTP, décode leurs encodages, applique TLS, CORS, CSP serveur, SRI et redirections. Les scripts tiers/CDN, formulaires POST, Fetch/XHR avec corps, cadres et connexions WebSocket empruntent les API natives ; ils ne sont plus filtrés par le courtier de lectures Genez. Cela expose les capacités du moteur, sans revendiquer leur conformité universelle.

Le mode Standard n’ajoute pas de CSP ou sandbox HTML, ne force ni `no-store`, ni `nosniff`, ni suppression de Referer. HTTPS uniquement, blocage tiers, DNT et GPC sont désactivés. L’interface et la validation de configuration demandent un profil protecteur pour utiliser les filtres Genez.

Un worker garde le même WebView pendant les navigations et rechargements. Les commandes Navigate/Reload/Back/Forward sont natives ; les événements Location/History mettent à jour l’URL et les boutons sans recréer la session. L’historique JavaScript est reflété par un instantané borné. Le stockage Web reste en mémoire dans cet onglet et disparaît avec son contexte. Les onglets d’un même profil Standard et d’une même route partagent leurs cookies selon la politique du profil.

Les préférences JavaScript/cookies/stockage restent natives. IndexedDB reste désactivée : le backend actuel n’assure pas des transactions avec rollback complet ; l’exposer comme fonctionnelle serait trompeur. Les permissions non implémentées sont refusées. La feature `native-media`, active par défaut, relie le backend local `genez-media-gstreamer` à Servo : lecture HTML audio/vidéo, décodage audio et graphe Web Audio utilisent les bibliothèques GStreamer du système. WebGL 1/2 sont compilés par défaut, avec disponibilité dépendante du pilote ; WebGPU reste absent. Les API activées et les limites expérimentales de Servo ne deviennent pas des garanties de conformité ou de fonctionnement sur tous les sites.

Les observations de requêtes natives sont journalisées avec un résultat « observé », sans inventer de réussite HTTP ou de volume de réponse. Le parent ne construit pas d’inventaire HTML complet dans ce mode. Les vues Local/Session de `SiteDataManager` et leur purge acquittée restent disponibles ; leurs clés, valeurs et tailles ne sont pas transmises.

## Composition et appels multimédias

La [liste d’affichage Servo](../engines/genez-servo/vendor/README.md) transmet à WebRender les filtres d’arrière-plan, les limites d’isolation des documents et les clips arrondis. Les polices variables utilisent les axes CSS pour la mise en forme et la rasterisation. La propriété non standard [`-webkit-font-smoothing`](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/font-smooth) permet un lissage en niveaux de gris. Les SVG intégrés reprennent les couleurs calculées de leur racine. WebRender peut teinter une image monochrome éligible sans décodage supplémentaire pendant la transition.

La [fenêtre multimédia](guide.md#appels-et-multimédia) utilise séparément Qt WebEngine 6.10 ou ultérieur. Elle fournit notamment WebRTC, WebAssembly, WebCrypto et IndexedDB temporaire. Le lanceur active l’implémentation native de `RTCRtpScriptTransform` dans Blink. Les scripts du site restent responsables du traitement des trames. La fenêtre n’injecte aucun script d’émulation. Voir les [limites de sécurité](security.md#fenêtre-multimédia-et-permissions) et les [tests locaux](implementation/qualification.md#vérifier-les-appels-sans-périphériques-réels).

## WebSocket dans les pages et les Web Workers

En Standard et Équilibré, les pages et les Web Workers utilisent directement `new WebSocket(url, protocoles)`.
Le moteur négocie un sous-protocole parmi ceux proposés. Il prend en charge les messages texte
UTF-8, `Blob`, `ArrayBuffer` et les vues typées. Il traite la fragmentation, les pings et les
fermetures dans le transport natif. Aucune extension de compression n’est négociée.
Le site garde la main sur la reconnexion et la reprise de ses messages.

[Le compteur `bufferedAmount`](https://websockets.spec.whatwg.org/#dom-websocket-bufferedamount)
permet à la page d’adapter sa cadence d’envoi. Genez retire les octets après écriture dans le
transport local, au prochain passage de la boucle JavaScript. Seul un accusé applicatif peut
confirmer leur traitement par le serveur.

Les diagnostics affichent l’origine et le type `WebSocket` pour chaque tentative déléguée.
Le chemin, la requête et les trames restent dans le moteur. Les règles et les limites sont
décrites dans [l’architecture réseau](architecture.md#connexions-websocket).

## Profils protégés et courtier

Lecture filtrée et Strict gardent le transport Genez : le document principal est téléchargé dans un worker applicatif et produit un inventaire initial. Servo reçoit les octets HTML d’origine et leurs en-têtes. Chaque sous-ressource repasse par le courtier : GET CSS/scripts/images/polices, GET/HEAD Fetch/XHR et OPTIONS de prévol. Le courtier fournit un seul saut et conserve le pipeline natif des redirections, modes Fetch, CORS et SRI.

Strict impose HTTPS, bloque les hôtes tiers et choisit `SameOriginRead`. Lecture filtrée choisit `CorsRead`. Verrouillé reste hors ligne. Cookies, POST/PUT, WebSocket, workers et cadres sont refusés dans ces profils ; une CSP Genez s’intersecte avec les CSP du serveur. Les formulaires GET restent soumis au `form-action` source et au contrôle du parent. Ces restrictions ne sont pas activées en Standard ou en Équilibré.

Le courtier partage quatre travailleurs entre les pages, à tour de rôle. Servo conserve au plus 64 demandes en cours ou en attente et en transmet quatre à la fois. La limite de 15 secondes inclut l’attente. Les réponses déjà expirées sont ignorées une seule fois pour les identifiants connus. Les contrôles de politique et de budget restent actifs.

Le transport natif dispose de sa propre file. Chaque processus admet au plus 256 demandes d’ouverture de connexion, dont 12 simultanées sur son canal privé. Les demandes en attente de créneau expirent après 3 secondes. Les opérations de cookies et de navigation gardent ainsi accès au canal. Le parent répartit les ouvertures sur 16 travailleurs partagés, avec 64 demandes en attente au maximum par génération d’onglet et une expiration en file après 5 secondes. La fermeture d’une génération retire ses demandes en attente. Le routage, la politique des hôtes et les restrictions de connexion locale restent appliqués.

La conversion texte suit BOM, charset HTTP puis déclaration HTML des 1 024 premiers octets ; CSS et XML utilisent leurs déclarations. `fetch_document` fournit une copie Unicode d’inventaire et les octets HTML décompressés pour Servo, afin de préserver les accents et l’encodage des formulaires historiques. Les adaptateurs Unicode et le texte brut représenté en HTML portent UTF-8 explicitement. gzip/Brotli/deflate et l’expansion UTF-8 sont chacun bornés ; les corps de redirection ne sont pas transcodés inutilement. [Encodages HTML](https://html.spec.whatwg.org/multipage/parsing.html#determining-the-character-encoding), [décompression reqwest](https://docs.rs/reqwest/0.12.28/reqwest/blocking/struct.ClientBuilder.html).

Le hook `http_network_fetch` distingue autorisation native explicite et réponse absente/canal abandonné. Standard et Équilibré choisissent explicitement le transport Servo ; un courtier protégé défaillant reste en erreur sans basculement. Le handshake annonce les capacités de document binaire et navigation native ; un ancien worker incompatible est refusé.

Les crates Servo modifiées sont conservées sous MPL-2.0 avec [provenance](../engines/genez-servo/vendor/upstream.json), sources et correctifs reproductibles. Ces contrôles et backends sont natifs, sans remplacement JavaScript des API de site.

## Rendu et interactions

Le processus conserve Servo, WebViews et contexte graphique sur son thread propriétaire. Les commandes et métadonnées traversent un protocole JSONL borné ; le chemin CPU peut transférer une image complète avec un en-tête `frame_raw` suivi de pixels RGBA8 binaires. Le parent valide les dimensions avant allocation, lit exactement la taille annoncée hors du thread UI et publie la surface de page. Le [chemin GPU](architecture.md) utilise des surfaces partagées quand leur import est validé. Le payload n’est ni encodé en PNG/base64 ni redécodé comme une image ; les exports PNG restent distincts.

Le desktop affiche la dernière frame en texture. L’identité du snapshot, sa révision et ses dimensions évitent les uploads lors d’un redraw inchangé. Un point egui correspond à un pixel CSS ; les anciennes images sont clippées pendant un redimensionnement, sans étirement incohérent. La molette et le pointeur sont envoyés à Servo, qui assure son propre défilement, hit testing et traitement des événements.

Les clics sont transmis uniquement à un viewport dont les dimensions correspondent à la frame affichée et à travers une zone non recouverte par une couche UI supérieure. Un redimensionnement ou une perte de focus relâche un bouton maintenu ; une sortie du pointeur efface le survol DOM. Le focus de page est propagé au moteur lorsque le worker annonce cette capacité. Le clavier est livré uniquement lorsque l’aperçu possède le focus. Les cinq boutons, les modificateurs Ctrl/Shift/Alt/Meta, la répétition clavier et les curseurs CSS traversent une frontière typée et négociée ; les caractères Unicode ne sont pas insérés deux fois par les événements clavier/texte. Les compositions IME et le presse-papiers restent incomplets. La capture DOM hors du viewport reste une limite du routage Servo. Le smoke desktop évalue les coordonnées du bouton de démonstration, envoie deux clics réels, vérifie `counter=2` et présente les images avant/après.

Un export PNG capture un instant du document parsé ; il ne garantit pas la fin de tous les téléchargements ou animations. Servo 0.7 peut laisser un état LoadComplete en attente lorsqu’un iframe est refusé par CSP ; l’aperçu vivant reste affichable dès sa première frame. Un formulaire ciblant un iframe nommé pendant sa navigation initiale peut encore être remonté comme une navigation principale dans le courtier protégé ; le test d’isolation attend la fin du chargement initial du cadre. Les demandes interdites restent refusées.

Les événements texte et collage sont regroupés dans une commande native bornée à 8 192 octets et 4 096 caractères Unicode ; les lots excessifs sont refusés avant toute saisie. Entrée respecte le premier bouton de soumission, sa valeur et son `formaction`. Les raccourcis de la barre et des onglets restent gérés par le desktop. La composition IME et la copie/coupe passent par des actions natives quand la page a le focus. Les [limites des interactions](implementation/browser-runtime.md) restent explicites.

En mode `GENEZ_SERVO_RENDERER=auto`, le moteur essaie l’adaptateur par défaut, puis la préférence haute performance si le premier échoue ou expose un renderer logiciel. Il conserve un contexte logiciel fonctionnel si aucun contexte matériel n’est obtenu ; `software` force le chemin de diagnostic. Le contexte retenu est remis courant après la destruction des essais rejetés. Cette préférence ne garantit pas un GPU discret : le choix dépend aussi du pilote EGL et des périphériques accessibles. La session graphique, les réglages de sélection GPU et la connexion audio sont transmis au worker par une liste explicite de variables d’environnement. Un pilote monotone de rafraîchissement natif réveille Servo pour les animations CSS et `requestAnimationFrame`, sans injecter de minuteurs JavaScript. Sa cible vaut 60 Hz par défaut ; `GENEZ_REFRESH_RATE_HZ` accepte de 24 à 240 Hz et doit correspondre à une cadence soutenable par la machine. L’API Web Animations est désactivée : dans Servo 0.7, `Element.animate` ne déclenche pas de lecture et plusieurs méthodes/propriétés restent absentes ; exposer ces stubs ferait échouer des initialisations de sites. `Ready` expose le nom OpenGL réel, car un adaptateur préféré matériel peut encore utiliser llvmpipe. La peinture se fait lors d’une capture, sans seconde peinture dans le callback de notification, et le retournement vertical du readback se fait en place. Une seule capture reste en vol. Son budget est aligné sur la cadence négociée : les échéances manquées sont sautées et la latence des transferts ne décale pas toutes les échéances suivantes. Les acteurs attendent les entrées, réponses et changements de visibilité par notification ; seuls les contrôles de santé conservent un délai périodique. Aucune cadence n’est garantie sur chaque page. Les pixels passent encore par la mémoire CPU puis la texture de l’interface ; la composition n’est pas partagée directement entre GPU/processus.

Le profil `browser` optimise le moteur, ses dépendances et le desktop. `sh scripts/build-browser.sh` compile hors ligne avec les outils provisionnés puis installe les trois exécutables aux chemins de lancement usuels, dont `target/debug/genez` ; ces binaires installés sont optimisés malgré le nom du répertoire. Les coûts et mesures reproductibles sont décrits dans [performance.md](performance.md), sans déduire une vitesse globale de l’architecture seule.

## Lecture multimédia

Le backend Rust charge l’ABI C de GStreamer 1.x avec `libloading` ; les appels FFI et la gestion des références restent dans un module dédié. Il n’utilise ni interpréteur Python, ni lecteur factice. Une bibliothèque, un symbole ou un plugin obligatoire absent empêche la lecture ; les erreurs de périphérique signalées par le pipeline sont remontées. La sortie `autoaudiosink` suit sa propre détection ; choisir `pulsesink` permet de diagnostiquer explicitement une connexion PulseAudio indisponible. `ready.audio_backend` vaut `gstreamer-native` lorsque les bibliothèques et plugins nécessaires sont présents, sans garantir qu’un périphérique physique ait déjà été ouvert ; l’ouverture a lieu au démarrage de la lecture.

Les ressources HTML média passent par Fetch Servo, puis par un `appsrc` alimenté en octets. GStreamer ne reçoit pas l’URL distante. Un spool privé immédiatement délié de son nom permet les seek et reste limité à 128 Mio par ressource ; il n’ajoute pas de fichier média persistant. Le PCM Web Audio est borné à environ 40 ms avant mise en attente du producteur. Les images vidéo sont remises à Servo en BGRA par une queue de deux images au plus ; cette copie CPU ne constitue pas un partage de textures GPU.

`autoaudiosink` choisit la sortie système. `GENEZ_AUDIO_SINK` accepte uniquement `autoaudiosink`, `pulsesink`, `pipewiresink`, `alsasink` ou un `fakesink` sélectionné explicitement pour les tests. Le moteur refuse le repli implicite vers une sortie muette et remonte la factory réellement ouverte, les avertissements et les erreurs dans des diagnostics bornés. Un échec média ne transforme pas le chargement de toute la page en échec. L’interface Paramètres expose le nom réel du renderer, le mode matériel/logiciel identifié, les capacités Web Animations/WebGL/MSE, l’horloge, le backend audio et sa sortie observée. Elle ne présente pas cette disponibilité comme une preuve d’audibilité.

Le streaming adaptatif dispose d'un raccordement natif `MediaSource`/`SourceBuffer` au lecteur HTML, avec pistes audio/vidéo séparées et horloge commune. `ready.media_source` dépend de la bibliothèque MSE locale vérifiée, de JavaScript et du choix de Standard ou Équilibré. Le support MIME dépend des conteneurs et décodeurs effectivement installés. Les URL d'objet restent soumises à CSP et sont libérées à la fermeture du document ; leur registre reste limité au document créateur. Un test local réussi ne prouve pas le fonctionnement complet du lecteur YouTube en ligne.

IntersectionObserver v1 est activé pour les éléments différés. Capture, WebRTC, routage MediaStream, `createMediaElementSource` et DRM/EME restent hors de cet adaptateur. Les profils protégés refusent toujours les ressources média. Voir [le guide audio et les scénarios de validation](audio.md).

## Supervision du moteur vivant

Le desktop conserve jusqu’à 24 onglets. Quatre processus Servo sont admis au démarrage et le plafond dynamique atteint huit si les mesures RSS et PSS le permettent. L’acteur borne ses entrées à 128 messages et 2 Mio. La sortie sépare les 128 événements courants des images et des erreurs terminales. Quand la capacité est atteinte, la page propose de réessayer.

Les générations et tombstones empêchent ouvertures ou réponses tardives de restaurer un contexte fermé. Les tables suivent jusqu’à 4 096 identités d’onglet. Fermeture, purge et changements de paramètres ferment les sessions concernées sans attendre sur le thread UI. Standard et Équilibré conservent leur contexte sur navigation/rechargement/historique ; les profils protégés conservent le renouvellement de génération. La commande d’arrêt en Standard appelle la méthode native de Servo sur le thread de script. Elle reste indépendante des fonctions JavaScript définies par la page.

Le parent impose 10 secondes pour l’initialisation et 5 secondes pour les réponses aux pings et aux captures. Les lecteurs datent la réception complète. Avant de conclure à un dépassement, le superviseur traite dans l’ordre les réponses déjà reçues à temps sur le canal concerné.

Une évaluation constante surveille séparément le thread JavaScript toutes les deux secondes lorsque JavaScript est activé. Son délai est de 5 secondes. En navigation native, un `Pong` corrélé à une commande postérieure à la sonde permet d’attendre jusqu’à 12 secondes au total. Le bureau garde l’image, suspend les entrées de la page et propose un arrêt manuel. La réponse attendue permet une reprise automatique. Des erreurs explicites de contexte indisponible pendant le chargement natif ont une limite distincte de 30 secondes.

Sous Linux, la RSS est contrôlée environ toutes les 500 ms et un processus au-delà de 1 536 Mio est arrêté. Chaque image brute est validée avant allocation, avec une limite de 4 096 par côté, quatre octets par pixel, 8 388 608 pixels et 32 Mio. Ces limites s’appliquent aussi au viewport du bureau et permettent le rendu en 3 840 × 2 160. Le port de page refuse le PNG. Les exports PNG restent disponibles dans la CLI. L’IPC limite chaque ligne JSON à 8 Mio. Le contenu brut est séparé et borné.

Uniquement dans les profils protégés, le courtier limite chaque ressource à 2 Mio, l’ensemble des sous-ressources à 8 Mio et 128 sauts par page, avec 64 sauts par fenêtre de 30 secondes. Servo applique sa limite native de 20 redirections ; chaque saut consomme ce budget et repasse par la politique. Le document principal possède ses propres budgets de navigation. Ces plafonds ne garantissent ni une latence constante ni une limite mémoire globale ; le confinement OS fort manque encore.

## Cœur interne HTML5/CSS/Boa

Le point d’entrée `WebEngine::render(PageRequest)` reçoit URL, HTML ou `DomDocument`, feuilles autorisées et viewport. `BrowserEngine` calcule un snapshot immuable ; il ne télécharge rien. `StaticHtmlEngine` reste disponible pour les usages de lecture hérités.

`genez-dom` construit l’arbre HTML5 avec html5ever via scraper. Une arène donne des `NodeId` stables et une révision de mutation. Sélecteurs, fragments contextuels de tableaux/select/SVG, `template.content`, clonage et validation des snapshots sont testés. Le host natif Boa travaille directement sur ce type Rust ; une recherche DOM ne sérialise pas et ne reparcourt pas du HTML.

`genez-css` tokenise avec cssparser et produit des valeurs typées : origines, spécificité, `!important`, styles inline, héritage, variables et cycles bornés. Les feuilles `<style>` et `<link>` suivent l’ordre DOM. Une feuille externe garde l’identité de son lien et son URL déclarée ; l’URL finale après redirection devient sa base. Les shorthands contenant `var()` conservent leurs valeurs effectives après les réinitialisations de longhands.

`genez-layout` convertit les styles vers Taffy 0.9.2 puis émet boîtes, fragments de texte, clipping, hit testing et liste de dessin. Flexbox, Grid simple, box model, positions absolues, espaces inline et règles média sont exercés. La mesure native utilise les polices egui ; l’export SVG utilise une police et mesure monospace déterministes. Les coupures de texte respectent les graphèmes Unicode.

Boa conserve un realm par page, ses variables et écouteurs dans un processus enfant. Classes, fonctions fléchées, promesses, `async`/`await`, mutations DOM, `style`, `classList`, `dataset`, `getComputedStyle`, événements capture/bulle, `once`, `preventDefault` et resize sont présents. Les événements sont sérialisés ; la navigation par défaut d’un lien attend le résultat JavaScript.

Ce cœur n’expose pas encore modules ES, Fetch/XHR, WebSocket, workers, minuteurs, `requestAnimationFrame`, stockage Web, Shadow DOM ou MutationObserver. Les scripts ajoutés dynamiquement restent inertes ; `async`/`defer` est simplifié. Images, cadres, polices et médias ne sont pas chargés. `position: fixed`, layout inline remplacé, typographie avancée, animations, gradients, transformations et CSS Grid complet restent incomplets.

Une CSP présente conduit ce chemin interne à refuser JavaScript et feuilles externes ; SRI déclaré conduit au refus de la ressource concernée. Ce comportement conservateur est distinct du traitement CSP par Servo. Les sources textuelles internes sont UTF-8.

## Comparaison des chemins livrés

| Fonction | Servo dans le desktop | Cœur interne |
| --- | --- | --- |
| Sélection | Défaut obligatoire ; profil Standard | `--internal` explicite |
| HTML/CSS/JavaScript | Servo / SpiderMonkey / WebRender | DOM canonique / cssparser / Taffy / Boa |
| Modules ES et TLA | Cas réels validés | Non exposés |
| Images et polices HTTP(S) | GET binaires contrôlés | Emplacements/inventaire inertes |
| Clic et défilement | Entrées traitées par Servo | Hit testing et clics DOM internes |
| Clavier | Saisie et composition IME sur la page active, validation matérielle à compléter | Contrôles HTML incomplets |
| Audio/vidéo | Standard : HTML média et Web Audio via GStreamer système ; codecs et sortie requis | Non exposés |
| Animations | CSS et RAF ; horloge native configurable, 60 Hz par défaut ; Web Animations désactivé car incomplet | Non exposées |
| WebGL/WebGPU | WebGL 1/2 compilés, pilote requis ; WebGPU absent | Non exposés |
| Cookies | Partagés par profil et route en Standard, refusés en modes protégés | Session propriétaire possible en profil Équilibré |
| Fetch/XHR | Standard : réseau natif et corps ; profils protégés : GET/HEAD contrôlés | Non exposés |
| Stockage Web | Standard : actif et conservé par onglet ; profils protégés : opt-in par page | Non exposé |
| Formulaires GET | Disponibles avec contrôles de navigation/CSP | Non exposés |
| POST/PUT et WebSocket | Standard : transport natif ; profils protégés : refusés | Non exposés |
| Inventaire DOM analysé | Standard : observations de requêtes ; profils protégés : inventaire initial et réponses mesurées | DOM courant après mutations |
| Export | PNG réel du compositeur | SVG de la liste de dessin |

Les limites détaillées et résultats exécutés figurent dans [architecture.md](architecture.md), [security.md](security.md) et [validation.md](validation.md).
