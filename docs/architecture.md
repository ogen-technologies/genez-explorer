# Architecture Genez

Le [guide du runtime](implementation/browser-runtime.md) décrit le contrat de version, le confinement Linux obligatoire pour la compilation de production et les limites validées. La [conception initiale](implementation/next-core-isolation.md) conserve les objectifs à plus long terme.

## Frontières et composition

Les [points d’entrée du code](README.md#suivre-une-requête-dans-le-code) permettent de suivre une requête depuis la ligne de commande ou le bureau. La version des programmes et le contrat de communication sont vérifiés séparément pendant la construction. Le paquet Ubuntu installe les trois exécutables dans `/usr/lib/genez-explorer/`. Le processus parent retrouve le moteur et la bibliothèque MSE à partir de son emplacement réel, y compris au lancement via un lien symbolique.

```mermaid
flowchart TD
    Desktop[Navigation GenSpeak ou menu multimédia] --> Session[Superviseur multimédia Rust]
    Session -->|URL HTTPS et durée de vie par tube| Qt[Qt WebEngine temporaire]
    Qt -->|Accord dans une boîte native| Devices[WebRTC et services du bureau]
    UI[Desktop egui / CLI] --> App[Browser : onglets, générations, cas d’usage]
    App --> Domain[Domaine : politiques, historique, analyse]
    App --> Network[NetworkPort : un saut HTTP]
    App --> Page[PagePort : page vivante et événements]
    App --> Internal[WebEngine et ScriptPort : cœur interne]
    HTTP[reqwest / rustls] -. implémente .-> Network
    Runtime[ServoPageRuntime supervisé] -. implémente .-> Page
    Runtime --> Process[Processus Servo / SpiderMonkey / WebRender]
    Process --> Native[HTTP et TLS natifs Servo]
    Native --> Sockets[Connexions TCP et cookies du processus parent]
    Runtime --> Launcher[Lanceur et bootstrap des processus]
    Internal --> Launcher
    Launcher --> Inventory[Inventaire HTML isolé pour Servo]
    UI --> Downloads[Téléchargements explicites]
    Downloads --> HTTP
    Process --> Broker[Courtier parent : profils protégés]
    Process --> Media[Backend média Rust / ABI C]
    Media --> GStreamer[GStreamer système : PCM et images BGRA]
    Broker --> Domain
    Broker --> Network
    Process --> RGBA[CPU : RGBA borné et négocié]
    RGBA --> Prepare[Worker de préparation CPU]
    Prepare --> Texture[Texture persistante et zones modifiées]
    Texture --> UI
    Process --> Blit[GPU : copie entre framebuffers]
    Shared[GBM / EGL : pools de surfaces] --> Blit
    Blit --> DMA[DMA-BUF et fences natives]
    DMA --> UI
    UI --> Clock[Cadence du viewport racine]
    Clock --> Process
    Internal --> DOM[DOM canonique et CSS typée]
    DOM --> Layout[Taffy / TextMeasurer / liste de dessin]
    Layout --> UI
```

`genez-domain` porte les décisions pures. `genez-application` possède les onglets, générations, navigation et contrats. `genez-infrastructure` implémente HTTP, courtier de ressources et supervision des processus. `genez-gpu` isole les opérations natives Linux EGL/GL/GBM et le transfert de descripteurs ; ses bibliothèques sont chargées dynamiquement. `engines/genez-servo` est compilé dans un package séparé à cause de ses dépendances natives ; il est relié au desktop par le port de page vivant.

Les structures encapsulées et traits Rust remplacent les hiérarchies de classes. Les objets `dyn` restent aux frontières remplaçables ; `Arc` partage adaptateurs et snapshots. `Browser::with_page_runtime` compose le chemin Servo, `Browser::new` le cœur interne. Le desktop exige Servo et démarre en Standard ; `--internal` choisit explicitement le laboratoire interne. La CLI demande `--servo` explicitement.

## Navigation Servo

Le profil détermine le propriétaire du transport, sans modifier les ports de présentation.

En **Standard**, `Browser` ouvre directement `PageOpen { native_navigation: true }` avec URL et paramètres. Il ne télécharge ni ne parse le document dans le parent. Un processus Servo conserve le WebView et le stockage Web de cet onglet. Les cookies sont gérés par le parent. Navigate, Reload, Back et Forward s’appliquent au même contexte natif ; les notifications d’URL et d’historique synchronisent le contrôleur sans rouvrir le worker. Le premier document et les ressources utilisent HTTP natif Servo, avec corps de requête, cookies, authentification HTTP et contrôles Web du moteur. Le hook d’interception autorise explicitement ce transport ; une réponse abandonnée n’est jamais assimilée à une autorisation implicite.

Dans les **profils protégés**, les workers applicatifs chargent le document principal et en calculent un inventaire initial. Servo reçoit les octets HTML et leur charset. Le courtier parent fournit les sous-ressources GET/HEAD et OPTIONS sous contrôle des politiques et budgets. Les CSP serveur restent intersectées avec une CSP Genez, les cookies sont refusés et chaque navigation de document repart dans une nouvelle génération. Le laboratoire reste hors réseau.

Dans les deux chemins, Servo possède DOM, JS, styles, layout et compositeur. Titres, état de chargement, historique, observations et surfaces traversent un IPC borné. Aucun objet DOM/JS natif ne traverse ce port. L’acteur publie une `PageSurface` CPU ou externe selon les capacités négociées. Le chemin CPU fournit les pixels RGBA sous forme d’image linéaire ou de tuiles partagées. Le chemin GPU publie une ressource opaque avec l’identité de sa surface partagée. Le port de page refuse le PNG, qui reste disponible pour les exports.

L’analyse Standard observe des demandes confiées au réseau natif, sans statut ni volume de réponse mesurés et sans inventaire initial issu du parseur parent. Le chemin protégé conserve ces mesures et son inventaire HTML, qui ne constitue pas un miroir du DOM vivant.

## Contrat de page et présentation

Le chrome natif suit la direction [GENEZ Minimal Desktop](implementation/native-ui.md) : onglets de **48 points**, navigation de **40 points**, soit **88 points** au total, et rail fixe de **56 points**. Le site occupe le reste du viewport, sans rembourrage ni arrondi décoratif. Les téléchargements, la confidentialité et le menu sont dans la barre supérieure ; le portefeuille reste accessible depuis le rail et les menus.

`shell.rs` partage une même table de destinations entre rail et menu de navigation. Ce menu de **260 points** et les popovers de **352 points** sont des surfaces superposées ; ils ne modifient ni les dimensions, ni les pixels, ni le DOM du site. L’état `Panel` appartient au desktop, séparément des vues et des onglets de `Browser`. Leur ouverture libère le pointeur et le focus natifs. Le renderer bloque les entrées de page, y compris le clavier et la molette, jusqu’à la fin de la frame de fermeture, tout en conservant la présentation des images du moteur. Les débordements du rail, des onglets et des panneaux sont traités dans les surfaces natives.

`theme.rs` centralise graphite, surfaces, accent `#87C6BF`, icônes et transitions de 150 ms. Une seule famille proportionnelle locale egui remplace la police d’affichage Lato ; aucun service de polices distant n’est ajouté. `theme::set_reduced_motion` configure ensemble les transitions et le défilement programmatique, depuis le menu ou `GENEZ_REDUCED_MOTION=1`. Ce choix reste en mémoire. La version d’egui utilisée n’expose pas la préférence d’animation du bureau ; la page Web conserve ses propres réglages d’animation.

`privacy_view.rs` présente l’origine de l’URL active et distingue navigation demandée, adresse en erreur et page consultée. Le contrat de page ne fournit ni détails TLS/certificat, ni classement et compteur de traqueurs, ni favicons : l’interface affiche **« Non évalué »** pour TLS et pistage, une icône de page générique et un accès aux réglages globaux. Les restrictions locales par origine couvrent la copie, les demandes d’authentification HTTP et la commande d’enregistrement du menu contextuel. Un schéma HTTPS n’est jamais transformé en garantie de sécurité du site. Aucun fournisseur Web3 ni autorisation dApp n’est simulé.

Le panneau Historique pilote `Browser::set_history_enabled`. La désactivation ferme les pages, vide visites et analyse, annule les sauvegardes d’onglets en attente et retire le fichier de session. Les lectures et écritures restent bloquées tant que `history_disabled` est enregistré. À la réactivation, les pages encore visibles restent exclues des visites et des sauvegardes jusqu’à la navigation suivante. Servo conserve une seule entrée pendant la suspension. Les cookies ont leur propre cycle de vie. Le menu et le rail ne construisent les vues Analyse/Paramètres que lorsqu’elles sont choisies.

`PagePort` fournit `open`, `input`, `close` et `poll`, ainsi que les rappels de réveil et la sélection de la page effectivement présentée. `PageInput` transporte resize, focus, pointeur, touche DOM, défilement, évaluation de diagnostic, demande de capture et inspection/effacement du stockage. `PageEvent` transporte ouverture, capacités effectives du moteur, chargement, frame, titre, navigation, audit, résultat d’évaluation, sites/zones de stockage et erreur. Le focus est négocié à l’initialisation pour conserver la compatibilité avec les anciens workers. Toutes les opérations UI sont non bloquantes et les files sont bornées.

Le renderer egui présente la dernière surface prête : texture persistante préparée depuis les pixels CPU, ou callback GL qui échantillonne une image DMA-BUF importée. Le cache suit l’onglet, l’identité de la frame, la révision et les dimensions ; les imports externes suivent aussi l’époque et le slot. Un redraw réutilise la surface déjà prête. Un point egui correspond à un pixel CSS : l’image n’est pas étirée pour masquer un décalage de viewport. La molette physique produit un événement DOM `wheel` en pixels. Le moteur décide de l’action par défaut après les gestionnaires JavaScript. Les deltas fractionnaires sont conservés. Le regroupement concerne uniquement des mouvements consécutifs de même nature au même point et sans inversion de direction. La commande programmatique `scroll` reste distincte.

Une image ayant encore les anciennes dimensions bloque les nouveaux clics jusqu’à réception du viewport demandé. Les commandes au premier plan interceptent leurs propres clics ; le desktop conserve le relâchement d’un appui hors de sa surface. Servo peut toutefois rejeter cet événement lorsque le hit-test est vide : la capture DOM hors du viewport reste incomplète. La sortie du pointeur efface le survol DOM et le transfert du focus vers le chrome envoie une perte de focus native. Le correctif des événements enter/leave traite aussi les transitions sans cible liée, sans supprimer les événements des ancêtres.

Les touches nommées et caractères Unicode sont transmis lorsque l’aperçu possède le focus, avec répétition et modificateurs Ctrl/Shift/Alt/Meta. Cinq boutons de souris et les curseurs CSS traversent des contrats typés ; les anciennes commandes restent négociées pour les workers précédents. Le contrat `Action` et `Notice` transporte les compositions IME, les recherches, les menus et le presse-papiers. Une copie exige une action récente dans la page active. Les entrées sont transmises avant la préparation ou l’import de l’image ; leur traitement ne dépend pas de l’arrivée d’une nouvelle frame.

Dans le [service de pages](../crates/genez-infrastructure/src/pages.rs), la file d’événements admet 128 entrées. À saturation, le service retire d’abord une ancienne observation d’audit. Si la file ne contient que des résultats de page, il rejette l’observation entrante. Les images suivent une file distincte qui conserve la surface la plus récente pour chaque session.

## Présentation CPU et surfaces GPU partagées

`PageSurface::Cpu(Arc<PageFrame>)` contient des pixels immuables. `PageSurface::External(Arc<PageExternalFrame>)` contient dimensions, révision, époque, slot et identifiant de frame, avec une ressource `PageSurfaceResource` opaque. L’application ne manipule aucun FD, nom GL ou handle EGL ; l’infrastructure possède `SharedGpuImage` et ses descripteurs. Les générations de page et les époques de pool empêchent une ancienne image, un acquittement ou une libération de remplacer la session courante.

Avec `with_desktop_surfaces`, une première image complète peut servir de base à une `PageSurface::CpuTiled`. La carte de tuiles de 128 × 128 pixels partage les pixels inchangés par `Arc`. Chaque mise à jour copie seulement les tuiles touchées et libère la référence à la base dès que toutes les tuiles sont matérialisées. Une référence faible vérifie l’identité du prédécesseur immédiat. Si la texture a sauté des révisions, le convertisseur compare les allocations des tuiles en coordonnées physiques. Deux tuiles non matérialisées doivent partager la même image de base. Les zones contiguës se regroupent dans la limite de 16 rectangles. À partir de 75 % de couverture, ou si cette limite est dépassée, la conversion redevient complète. La carte ne retient aucune chaîne d’images.

Pour le défilement vertical, Servo compare tous les octets RGBA qui resteraient visibles après la translation proposée. Si tous les pixels correspondent, seule la bande découverte est transmise. Quand les deux processus acceptent `scroll_patches`, la bande peut être suivie de corrections disjointes pour un bandeau fixe ou une animation. Le moteur conserve le calcul ordinaire dès que celui-ci coûte moins d’octets, que les corrections sont trop nombreuses ou que la mise à jour mixte atteint la moitié de l’image. L’origine verticale de la texture avance circulairement. Le rendu utilise au plus deux rectangles texturés et le flou des panneaux lit les mêmes lignes logiques.

Le contexte hors écran de Servo peut conserver sa cible entre deux peintures vérifiées. WebRender fournit une région englobante en coordonnées du périphérique. La lecture GL inverse l’axe vertical et vérifie les bornes. Pour une région complète, la comparaison peut parcourir directement les lignes GL dans l’ordre inverse, puis remettre uniquement les octets transmis dans l’ordre de la page. Une navigation, un redimensionnement, une invalidation, un changement de cible ou une base absente imposent une reprise complète.

Le repli CPU conserve la lecture du framebuffer dans Servo et l’upload d’une texture egui. Le worker natif recycle des buffers exclusivement possédés ; le parent valide les dimensions et les deltas avant publication. Dans le desktop, `PreparationWorker` calcule différences, conversion couleur et patches hors du thread UI. Il conserve au plus une conversion active, un successeur remplaçable et un résultat. Un résultat n’est appliqué que si son onglet, son époque et sa véritable image de base correspondent encore à la texture affichée ; sinon la dernière demande est recalculée depuis cette base. Des pixels identiques ne déclenchent aucun upload. Le thread UI transmet les entrées, récupère les résultats prêts et programme les mises à jour de texture, sans comparaison/conversion de la frame entière ni attente de fin du worker. Le glass CPU échantillonne sur l’UI uniquement la région du panneau dans une miniature bornée à 96×240 pixels et 15 Hz ; le glass GPU échantillonne la surface effectivement présentée, sans lecture CPU supplémentaire.

Sur Linux, le chemin GPU commence par le contexte EGL courant du desktop et son render node DRM réel. L’hôte alloue des BO GBM sur ce même périphérique ; le FD du render node est transmis au worker par le canal privé. `DisplayLease` conserve le périphérique GBM et l’EGLDisplay initialisé. La connexion Surfman locale retient cette lease dans ses clones et ses devices, y compris les connexions utilisées par WebGL. Le choix explicite de ce display évite de changer les variables PRIME du processus. Seuls les formats RGB monoplanes ABGR8888/ARGB8888 avec modificateur explicite commun aux deux contextes sont admis.

Avant activation, `Context::self_test_shared_surface` alloue et importe deux BO de 16×16 pixels, rend quatre couleurs synthétiques avec le shader de présentation et vérifie orientation, alpha prémultiplié et fences natives. Les attentes de fences partagent un délai de 500 ms, sans `glFinish`. Une seule lecture diagnostique de **1 Kio**, sans contenu Web, vérifie les pixels ; le succès est conservé par le contexte et seul le format validé est annoncé. Ce délai borne les attentes explicites de fences, pas un appel pilote bloqué. En régime GPU établi, la peinture des pages ne fait aucun readback ni upload CPU : Servo peint son framebuffer, effectue un blit GPU vers le slot GBM importé et exporte sa fence d’acquisition. Les captures explicitement demandées et le repli CPU gardent leur chemin de lecture propre.

Chaque session GPU admet **trois slots par pool et au plus deux pools**, le second permettant le remplacement lors d’un resize ou d’une invalidation. La limite est de 96 Mio par pool. Le budget partagé réserve au plus 192 Mio de surfaces décrites pour l’ensemble des acteurs du navigateur. Les allocations internes de WebRender et du pilote sont comptées séparément par le système. Le parent garde les BO jusqu’à l’acquittement de retrait du worker. Le worker n’acquitte un pool retiré qu’après libération de tous ses slots ; un slot en vol ne peut pas être réécrit. Une seule capture peut être en vol. Le retrait de la file rend le crédit de transport. Avec l’horloge de fenêtre, deux révisions au maximum restent en préparation ou en attente de présentation. Le bureau confirme la préparation puis la soumission au `AfterSwap` racine, en vérifiant le dessin pour les images externes. Une image abandonnée restitue son crédit. Une échéance de 100 ms permet de reprendre si un rappel manque. Les clients sans fenêtre utilisent uniquement le crédit de transport.

Sous Linux, le compositeur tente par défaut de peindre directement dans le framebuffer importé après validation du format et autotest du contexte producteur. La cible est restaurée à la sortie du dessin. `GENEZ_DIRECT_GPU=0` désactive cette tentative. Un échec désactive ce chemin pour le pool et relance une peinture complète suivie du blit. `GENEZ_GPU_DAMAGE=1` autorise un blit régional. Chaque slot reçoit une copie complète au premier usage. Ensuite, il cumule au plus quatre zones depuis sa dernière utilisation. Le moteur fusionne les zones proches et revient à un rectangle englobant en cas de saturation. Toutes les coordonnées sont vérifiées avant la première copie et le lot produit une seule barrière de synchronisation. Une erreur de partage conserve le repli CPU.

Le desktop sonde la fence d’acquisition sans attendre et l’importe comme dépendance GPU avant d’échantillonner l’image. Si elle est en attente, `FenceWatch` surveille un duplicata sur un thread Linux et réveille la fenêtre dès le signal. La présentation garde le descripteur original pour l’import ou la restitution au producteur. La dernière surface prête reste visible pendant cette attente. Une fence d’acquisition non signalée après deux secondes déclenche le repli. Après la dernière peinture de la page et de ses panneaux glass, la frontière `AfterPaintBeforeSwap` exporte la fence de libération ; le worker attend son signal avant de rendre le slot réutilisable. Une libération porte l’époque, le slot et l’identifiant exact de la frame. La fermeture, le resize et le passage en arrière-plan retirent les surfaces par ce même mécanisme. Imports et objets GL restent sur leur thread/contexte d’origine ; leur destruction est différée si ce contexte n’est pas courant. Les EGLImage encore en attente sont détruites avant la fin de leur display, même sans contexte courant, sans supprimer de noms GL dans un contexte étranger.

L'import natif et le bail d'une frame sont distincts : `CachedSlot` conserve la surface importée après libération du bail, pour la réutilisation du même slot. Seuls les baux actifs peuvent servir d'image présentée ou de précédente image prête. Les plans du pool sont exportés une fois et partagés entre frames par `Arc<OwnedFd>` ; leur réexport n'est pas dans le chemin de capture. Le desktop conserve au plus six imports, appartenant à deux générations et un onglet. Une référence faible au pool invalide un import après acquittement de retrait ; sa destruction attend la prochaine frontière GL propriétaire. Un changement d'onglet, le repli CPU, la suspension et la fermeture demandent aussi sa purge.

Le canal d’images `GZIM` version 1 utilise un socket Unix privé. Ses limites générales sont de 64 Kio de métadonnées JSON, 32 Mio de données binaires et cinq descripteurs. Sur le trajet des captures, le bureau n’accepte que 4 Kio de métadonnées et au plus un descripteur. Les commandes de partage reçues par Servo excluent tout contenu binaire et admettent au plus les trois plans du pool. Le format conserve la compatibilité avec les émetteurs qui transfèrent les descripteurs sur le premier octet seul.

L’émetteur rassemble le préfixe, les métadonnées et les pixels dans un seul `sendmsg` quand le socket accepte le message entier. Une écriture partielle reprend au premier octet manquant sans renvoyer les droits [SCM_RIGHTS](https://man7.org/linux/man-pages/man7/unix.7.html). Le destinataire prend immédiatement possession des descripteurs avec fermeture à l’exécution. Avant de réserver les pixels, il vérifie le format et les dimensions, puis consomme une autorisation de capture CPU unique liée à la demande, à l’onglet et au canal négocié. Les rectangles du delta déjà validés passent directement à la reconstruction. Le repli historique sur la sortie standard reste disponible si le canal privé est absent au démarrage. La rupture d’un canal négocié termine la session.

Une réponse GPU circule exclusivement sur le canal privé. Le bureau contrôle le [fichier de synchronisation Linux](https://docs.kernel.org/driver-api/sync_file.html) à la réception avec `fstatfs` puis `SYNC_IOC_FILE_INFO`. Cette interrogation ne demande aucun tableau de résultats. L’acteur vérifie l’identité de la capture, le pool confirmé, les dimensions et la disponibilité de l’emplacement. L’interface attend toujours le signal avant de présenter l’image et restitue la dépendance de fin de lecture après le dernier dessin. Aucune modification des autorisations Landlock ou seccomp n’est nécessaire pour cette vérification côté bureau.

Les commandes fréquentes de capture, de pointeur et de défilement sont typées. Le fil d’écriture les encode dans 256 octets sur la pile, séparateur JSONL compris. Les messages GPU utilisent 512 octets sur la pile pour les petits en-têtes. Les commandes plus volumineuses disposent de limites distinctes. Seule la saturation arme une demande de réveil du producteur. Une nouvelle tentative immédiate couvre le cas où le lecteur aurait déjà libéré une place. Les erreurs d’écriture réveillent systématiquement le propriétaire.

Les rappels eframe GL délimitent `BeforePaint`, `AfterPaintBeforeSwap`, `AfterSwap` et `Destroying`. Seule la fenêtre racine pilote l’horloge externe. La fréquence du moniteur est négociée entre 24 et 240 Hz, avec 60 Hz en secours et `GENEZ_REFRESH_RATE_HZ` comme réglage explicite. Le moteur envoie `frame_interest` au début d’une animation et au premier cycle sans rappel en attente. Ce dernier cycle laisse à Servo le temps de réinscrire ses rappels asynchrones. Les moteurs pilotés par leur horloge interne gardent leur minuterie monotone.

L’option `omit_motion_acks` de `configure_presentation` est désactivée par défaut. Le bureau l’active avec l’horloge externe pour éviter les réponses `accepted` aux mouvements et défilements réussis. Les pressions et relâchements des boutons, les entrées clavier, les changements de dimensions et les erreurs restent corrélés à la demande.

Le bureau regroupe les cycles observés pendant une capture ou lorsque les deux images autorisées sont encore en attente de présentation. `BeginFrameGate` ne transmet alors que la séquence la plus récente, après les entrées discrètes. Une animation peut démarrer sans pixels à mettre à jour. Le premier `frame_interest` réveille le bureau, puis `AfterSwap` entretient la cadence de la fenêtre. Le retour du compositeur Wayland mesure séparément les images réellement présentées.

Seule la page présentée reçoit les crédits de capture et les ticks du desktop. Le masquage d’un onglet ou la réduction de la fenêtre libère les images CPU du bureau, les textures, le flou, les références de delta et les buffers disponibles. Un échange en vol conserve sa base jusqu’à la validation de la réponse. Les pools GPU sont retirés après libération des slots. À la réapparition, le même document reçoit une capture complète sans navigation automatique. Les médias et timers suivent les politiques natives de visibilité. Le lanceur surveille la demande authentifiée de réinitialisation hors du thread graphique. Les réglages réseau/stockage du profil restent indépendants du transport d’images. Le changement de profil reconstruit le navigateur et ses workers ; sessions, surfaces, époques et données de navigation ne sont pas transférées entre profils, et aucune surface n’est persistée dans la restauration.

`PageCapabilities` distingue le pilote de rendu obtenu (`graphics_backend`, `renderer`) et le transport de présentation (`presentation_backend`, `presentation_fallback`), visibles dans la vue Sécurité. Un rendu matériel Servo peut donc rester présenté par CPU. Bibliothèque absente, contexte non EGL, renderer logiciel, format incompatible, échec d’import, budget dépassé ou erreur de fence sélectionnent le repli CPU ; une perte de pool ne ferme pas à elle seule la page. Les tests de protocole, de cycle de vie et de shader EGL logiciel ne valident pas le DMA-BUF ni les performances d’un GPU physique. Cette validation reste à effectuer sur une session Ubuntu disposant du render node et des pilotes ; aucune supériorité de performance mesurée n’est revendiquée ici. Voir les [mesures de performance](performance.md).

## Politiques de lecture et stockage

En Standard, les échanges utilisent les règles natives du Web sans filtres Genez et le choix des cookies est propre au profil. Pour les profils protégés, `JavascriptNetworkPolicy` sépare exécution JavaScript et accès réseau : Strict choisit `SameOriginRead`, Équilibré `CorsRead`, Verrouillé `DenyAll`. La même origine compare protocole/hôte/port ; la politique HTTPS/domaines/tiers s’applique toujours. Les lectures sont GET/HEAD ; OPTIONS n’est admis que pour un prévol natif GET/HEAD validé. Le serveur garde ses décisions CORS, sans ACAO synthétique. La configuration sérialisée sans les nouveaux champs reçoit `DenyAll` et `RejectAll`.

`StoragePolicy::PageMemory` est activé par défaut en Standard, optionnel dans les autres profils et inapplicable sans JavaScript ou en profil Verrouillé. Les préférences natives contrôlent `Window.localStorage` et `Window.sessionStorage`. Le processus dispose de `temporary_storage: true`, `config_dir: None`, SQLite ClientStorage en mémoire et CacheStorage RAM sans répertoire. Les connexions SQLite WebStorage/ClientStorage imposent et vérifient `temp_store=MEMORY`. Les préférences de cookies et de stockage suivent le profil ; les API expérimentales activées en Standard demandent encore une validation plus large.

`SiteDataManager` fournit une présence de zones Local/Session regroupée par domaine enregistrable/eTLD+1 avec repli sur l’hôte exact non enregistrable, au plus 64 sites. Le résultat ne mesure ni éléments, ni octets, ni origines exactes. `clear_storage` efface les sites signalés du profil de page isolé, relit l’état puis émet `cleared: true`. Le correctif `servo` applique le même repli d’hôte lors de la suppression. `Browser` conserve l’état précédent jusqu’à cet acquittement. Les valeurs et clés ne traversent pas le protocole. En Standard, les données survivent aux navigations et rechargements dans cet onglet ; fermeture, changement de paramètres, purge ou crash détruisent ce contexte. Les profils protégés conservent une durée limitée à la génération de page.

Les dépendances locales sont reliées par `[patch.crates-io]`, dont Servo, son réseau, ses préférences, le host DOM, le stockage, l’API de peinture, les bindings, le layout, Stylo et Surfman. Le code conserve ses licences originales, notamment MPL-2.0, et la [provenance des sources originales](../engines/genez-servo/vendor/upstream.json). Les patches ne modifient pas le cache Cargo global.

## Horloges, graphisme et médias

Un `RefreshDriver` commun suit les `BeginFrame` de l’hôte lorsqu’ils sont négociés ; sinon il fournit des échéances monotones à 60 Hz par défaut, configurables par `GENEZ_REFRESH_RATE_HZ` de 24 à 240 Hz, sans rejouer les échéances manquées après un rendu lent. En mode externe ou sans observateur d’animation, son délai de surveillance vaut 250 ms ; les événements natifs restent traités par réveil immédiat. `performance.timeOrigin` utilise un ancrage Unix stable ; `performance.now()` et rAF conservent leur base monotone. L’API Web Animations expérimentale de Servo 0.7 reste masquée car son playback et ses bindings sont incomplets ; CSS et rAF suivent leur chemin natif. WebGL 1/2 sont compilés par défaut et utilisent la connexion graphique du moteur, conservée aussi sur le display GBM négocié ; WebGPU reste absent.

Le worker utilise le display GBM négocié pour les surfaces partagées. Si ce chemin est indisponible, il essaie l’adaptateur graphique par défaut, puis la préférence haute performance et enfin le rendu logiciel. `ready` transmet le pilote OpenGL réellement obtenu et les fonctions effectivement disponibles. Le parent transmet une liste de variables de session graphique/audio après `env_clear`, sans recopier les secrets de shell sans rapport. Le choix de sortie audio et les bibliothèques système sont configurés par l’hôte, jamais par un document Web.

Le crate `genez-media-gstreamer` implémente les traits média de Servo dans le processus de page. Son module `ffi` possède les références natives et les bibliothèques ; les couches lecteur, source, décodage et sink interdisent `unsafe`. Fetch reste l’unique propriétaire des téléchargements : le lecteur ne transmet aucune URL distante à GStreamer. Un spool anonyme borné permet le seek local après téléchargement complet. Le PCM Web Audio suit la cadence du sink ; la vidéo publie des images BGRA avec une queue de deux images. Le lecteur HTML sépare une session Rust partagée des objets GStreamer possédés exclusivement par son worker. Le thread Script admet des commandes sans attendre une ouverture de périphérique, un seek ou une fermeture. La file contient au plus 16 commandes, traitées par tours bornés, et 32 lecteurs peuvent rester actifs dans un processus. Les getters utilisent un état Rust en cache ; StateChanged/SeekDone restent conditionnés à la réussite native. Les erreurs média remontent séparément des erreurs de chargement de page. Les capacités de démarrage décrivent les bibliothèques/plugins et le pilote, sans garantir une sortie physique ouverte. Voir [audio.md](audio.md).

Le streaming adaptatif suit une frontière distincte : les objets DOM
`MediaSource`/`SourceBuffer` valident les états et les vues typées, puis le
module Rust `mse` admet des opérations bornées sur la bibliothèque MSE locale.
Les ajouts et suppressions se terminent de façon asynchrone ; les retours vers
Script utilisent des handles tracés et une génération d'attachement. Le worker
de lecture possède le pipeline commun aux pistes audio/vidéo et son horloge.
Les segments arrivent depuis les API réseau natives du document. Le registre
des URL d'objet vérifie l'origine, conserve la source jusqu'à révocation ou
fermeture du document, et reste actuellement limité au document créateur.
La bibliothèque MSE sous LGPL a un SONAME propre et un marqueur de version ;
le chargement de symboles C reste isolé dans `ffi/mse.rs`.

## Cycle de vie et concurrence

Les pages sont identifiées par `(onglet, génération)`. Fermeture, paramètres et purge annulent les travaux et ferment les sessions concernées. En Standard, navigation et historique réutilisent le contexte natif. La commande d’arrêt appelle la méthode native de Servo sur le thread de script et conserve la session. Les profils protégés conservent l’annulation par génération. La fermeture signale l’acteur sans attendre sur le thread graphique ; celui-ci termine le processus. Une réponse obsolète ne peut remplacer la page courante.

Les tombstones et générations empêchent une ouverture tardive de ressusciter une ancienne session. Les tables de sessions Servo gardent au plus 4 096 identités d’onglet ; leur saturation refuse le travail et peut exiger de recréer le runtime. La purge conserve les générations et change l’époque du magasin de cookies interne.

### Services de site et routes

Le profil chiffre les définitions de routes et leurs identifiants d’accès. Une session d’onglets ne référence que les identifiants opaques des dérogations. `NetworkConfig::resolve` applique le choix explicite de l’onglet ou le défaut du profil. L’absence d’une route demandée produit une erreur. Un changement de route invalide la génération et ferme la page.

En Standard, un canal Unix privé relie chaque processus Servo à `SiteService`. Le parent fixe la route et la politique à l’ouverture. Il établit les connexions directes et routées et transfère uniquement le descripteur TCP connecté. Servo conserve TLS, HTTP et WebSocket. La négociation initiale vérifie la présence du service et le mode de routage. Le transport du courtier dispose de clients séparés par route et par index d’interface VPN.

`CookieStore` traite les opérations HTTP et DOM. La clé de recherche inclut la route et, selon le contexte, le site de premier niveau. La [liste des suffixes publics](../crates/genez-application/src/public_suffix_list.dat), copie locale de la Public Suffix List sous MPL 2.0, est chargée une fois. Le service de profils regroupe les changements persistants dans une file indépendante des adresses restaurables.

Le desktop accepte 24 onglets. Le nombre de processus actifs part de quatre, puis varie selon la mémoire disponible avec un maximum de huit. Les erreurs terminales disposent d’une file distincte par génération. Une page en attente ne s’ouvre que sur demande. Les images des pages masquées sont libérables indépendamment du contexte de navigation.

### Connexions WebSocket

Dans le profil Standard, Fetch vérifie les règles de la page, notamment `connect-src`, et
prépare l’origine et les cookies. L’adaptateur vérifie l’URL finale avec les règles réseau
JavaScript en tenant compte de la page ou, pour un worker autonome, de son origine.
Les profils protégés et les documents locaux refusent la connexion avant toute délégation au
courtier HTTP. Le tunnel utilise la route de l’onglet. Une erreur de proxy termine la tentative.
La [négociation HTTP](../engines/genez-servo/vendor/servo-net/websocket_loader.rs) valide le
sous-protocole et refuse les extensions non prises en charge. Fetch applique les cookies de la
réponse et HSTS avant de signaler `open`.

Le [transport](../engines/genez-servo/vendor/servo-net/websocket_loader/transport.rs) lit et écrit
concurremment dans une seule tâche Tokio. Aucun message applicatif ne transite par le JSONL
du bureau. Les limites portent sur les données utiles, hors tampons TCP, TLS et objets JavaScript.

| Ressource | Limite et comportement |
|---|---|
| Connexions | 64 par processus Servo, négociations TCP et TLS comprises |
| Ouverture et écriture | 15 s pour établir la connexion et 15 s par lot en écriture. Aucune expiration pour une connexion ouverte au repos |
| Envoi par connexion | 16 Mio ou 1 024 messages en attente, y compris les messages vides. Le dépassement ferme la connexion en erreur |
| Regroupement | Jusqu’à 32 messages déjà disponibles. Le lot se termine dès que son volume atteint 64 Kio ou que la file se vide |
| Réception | 16 Mio au maximum par message reconstitué. La file JavaScript dispose de 4 Mio de crédits avec un coût minimum de 32 Kio par événement. Un message plus grand que la fenêtre la monopolise. Un message supplémentaire peut attendre côté transport |
| Fermeture | 5 s pour attendre la réponse du pair après émission de la trame de fermeture |

Une annulation en cours d’ouverture libère le canal du document sans attendre le réseau.
Un changement de page ou l’arrêt d’un worker déclenche la fermeture des connexions ouvertes
avec le code 1001. [Le scénario local](../engines/genez-servo/tests/websocket_smoke.py)
vérifie le comportement côté serveur et les événements reçus par le script.

## Budgets du chemin Servo

Les limites de processus, IPC, images et supervision s’appliquent aux deux modes. Les plafonds de téléchargement et de nombre de requêtes du courtier ci-dessous concernent uniquement les profils protégés ; Standard utilise les limites natives Servo.

| Ressource | Limite appliquée |
| --- | --- |
| Processus de page actifs | 4 par défaut, plafond de 8 sur desktop |
| Entrées par acteur / événements de sortie | 128 entrées ou 2 Mio / 128 événements, images et erreurs terminales séparées |
| Identités suivies pour générations | 4 096 |
| HTML initial / réponse de ressource | 2 Mio / 2 Mio |
| Sous-ressources réseau par page | 128 sauts, dont 64 par fenêtre de 30 s ; 8 Mio cumulés |
| Redirections d’une sous-ressource | Limite native Servo de 20 ; chaque saut soumis au budget réseau et à la politique |
| Sauts réseau de sous-ressource en cours | 4 au total dans le runtime |
| Inspection stockage | 64 sites, zones Local/Session uniquement |
| En-têtes de réponse / requête | 128 et 64 Kio / 64 et 16 Kio, liste autorisée |
| Configuration processus | 16 Kio sérialisés |
| Ligne JSONL | 8 Mio |
| Frame IPC | Côté ≤ 4 096, au plus 8 388 608 pixels, pixels RGBA bornés à 32 Mio |
| Viewport du desktop | Chaque axe ≤ 4 096 pixels et produit ≤ 8 388 608 pixels ; 3 840 × 2 160 et portrait admis |
| Réserve CPU de l’hôte | 64 Mio partagés, deux buffers au plus par acteur, hors pixels actifs et texture |
| Surfaces GPU | 3 slots par pool, 2 pools par session, 96 Mio par pool, 192 Mio cumulés par navigateur |
| Canal images privé | En-tête 64 Kio, payload 32 Mio, au plus 5 FD par paquet |
| Autotest GPU / acquisition / confirmation d’import | Une lecture synthétique de 1 Kio ; attentes de fences 500 ms / 2 s / 5 s |
| Cadence de capture / initialisation / réponse attendue | Cadence du viewport racine si négociée, sinon 60 Hz ; cible de 24 à 240 Hz / 10 s / 5 s |
| Surveillance RSS Linux | Contrôle environ toutes les 500 ms, arrêt au-delà de 1 536 Mio par processus |

Le watchdog envoie des pings périodiques et contrôle aussi le thread JavaScript par une évaluation constante corrélée lorsque JavaScript est activé. Une réponse manquante provoque l’arrêt du processus, même si son compositeur répond encore. Le contrôle RSS est propre à Linux et ne garantit ni un plafond instantané ni une limite mémoire globale de l’application. Les budgets Boa ci-dessous ne s’appliquent pas à Servo.

## Cœur interne

`WebEngine::render(PageRequest)` reçoit URL, HTML ou `DomDocument`, feuilles autorisées et viewport. `BrowserEngine` assemble DOM HTML5 canonique, cascade CSS et `PageSnapshot` immuable sans télécharger lui-même de ressources. Les feuilles externes gardent l’identité de leur lien et leur URL finale de base. Le host Boa travaille sur ce même type DOM, sans sérialiser/reparser le HTML pour chaque sélecteur.

Un processus Boa persiste par page et conserve variables et écouteurs. Les événements sont sérialisés ; les clics peuvent attendre dans une file bornée et les resize sont regroupés. Le parent valide les snapshots avant publication. La navigation par défaut d’un lien attend le résultat JavaScript et respecte `preventDefault`.

Le layout Taffy et la peinture interne restent sur le thread UI, avec cache par snapshot/révision/viewport/échelle. L’export SVG consomme la même liste de dessin avec une mesure monospace déterministe. Images, cadres et médias restent inertes dans ce chemin.

| Ressource interne | Limite |
| --- | --- |
| Sessions Boa / workers applicatifs / file | 24 / 4 / 32 |
| Événements en attente / requêtes par acteur | 8 / 8 |
| DOM | 30 000 nœuds, profondeur 256, contenu 4 Mio, entrée et sérialisation HTML 2 Mio |
| CSS | 512 Kio par feuille, 64 feuilles, 1 Mio cumulé ; 4 096 règles et 20 000 déclarations |
| CSS externe / scripts externes | 8 téléchargements chacun, 512 Kio par ressource et 1 Mio cumulé chacun |
| JavaScript / IPC / délai | 64 sources, 512 microtâches par requête / 2 Mio / 3 s |
| Processus Boa Linux | Espace d’adressage 512 Mio, CPU cumulé 30 s |
| Layout / peinture | 60 000 boîtes / 100 000 commandes |

L’analyse garde 5 000 événements ; l’historique garde 128 entrées par onglet. Les compteurs sont maintenus à l’insertion/éviction, le filtrage est recalculé à changement de journal/critères et seules les lignes visibles sont peintes. La vue Analyse distingue l’estimation du document des mesures RSS et PSS du processus principal et des pages Servo, disponibles sous Linux quand les relevés sont complets. La somme des RSS compte plusieurs fois les pages partagées. Ces relevés ne détaillent pas le tas JavaScript ou la mémoire des pilotes GPU. Voir [engine.md](engine.md), [security.md](security.md) et [validation.md](validation.md).


## Profils et restauration

Les modèles BrowserProfile, ProfileCatalog et SessionSnapshot, ainsi que les ports ProfileStore/ProfileLease, appartiennent à genez-application. La validation de l’identité HTTP/JavaScript reste dans genez-domain. JsonProfileStore implémente le stockage local sous genez-infrastructure, sans dépendance à egui. Le desktop compose ces ports dans ProfileService : un worker disque, une file de commandes bornée et un seul checkpoint de session remplaçable. Les snapshots contiennent uniquement les adresses et la sélection, jamais les frames ni un contexte de moteur.

StartupApp conserve le même contexte graphique entre le sélecteur et le navigateur. ProfileManager possède le brouillon, distinct de SecuritySettings du Browser en cours ; SecurityEditor est partagé entre démarrage et vue de sécurité. Les changements d’identité sauvegardés s’appliquent à un nouveau Browser et à de nouveaux processus de pages. Les profils n’échangent ni leur session persistée, ni leurs cookies en mémoire. La restauration peuple les onglets suspendus puis ouvre uniquement la sélection. Le logo et Accueil sélectionnent un onglet d’accueil unique, tandis que le chevron anime la largeur du rail existant. Les panneaux flottants bloquent l’entrée vers la page pendant leur apparition et leur disparition.
