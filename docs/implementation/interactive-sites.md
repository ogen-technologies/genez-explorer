# Navigation interactive dans Genez

Essais du 28 décembre 2026. Plusieurs compilations portent le numéro 1.0.0. Les résultats décrivent des visites publiques anonymes et des scénarios locaux. Aucune saisie d’identifiants, acceptation de cookies facultatifs, lecture de média ni exception de sécurité par domaine.

## Facebook et WebGL sur une machine à deux GPU

Le 28 décembre 2026, les trois programmes installés et les sources correspondaient aux empreintes de compilation. En Standard, l’inspecteur et une fenêtre sur écran virtuel ont chargé le dialogue de Facebook. La fenêtre virtuelle ne vérifie pas le partage de surfaces sur le GPU dédié.

Sur Wayland, un hôte de diagnostic temporaire a ouvert la même page publique dans une fenêtre invisible avec le moteur de production installé. Sur NVIDIA, trois essais ont perdu le canal d’images en environ deux secondes, y compris sans rendu direct. Le journal du noyau indique un arrêt du thread WebGL dans `libnvidia-eglcore.so.595.112.07`. Sur Intel, le document répondait à la sonde et des images partagées ont été reçues. Le message générique d’erreur d’exécution ne permet pas à lui seul d’identifier la cause d’une panne passée.

La [sonde de démarrage](../../apps/genez-desktop/src/gpu_startup.rs) vérifie désormais le partage d’une image et la lecture d’un pixel vert en WebGL 1 et 2 dans le document local de démonstration. La validation se déroule dans le processus d’essai, avant l’ouverture d’un profil. Un résultat négatif, une erreur ou une expiration laisse le choix au système.

Sur le couple PCI `10de:25a0` et pilote `595.112.07`, le test de partage seul réussissait, puis le test local WebGL échouait. Genez exclut cette combinaison de la sélection automatique sans répéter le plantage au démarrage. Si la session graphique l’impose, la fenêtre conserve son GPU et Servo utilise le rendu de compatibilité. Un autre pilote revient dans le circuit de vérification. La politique de confinement et les réglages des sites restent inchangés.

Après correction, l’hôte de test a suivi deux parcours de 18 secondes en Standard avec le moteur installé. La sélection automatique a conservé Intel avec partage d’images. En imposant NVIDIA à la fenêtre, le partage avec Servo est resté désactivé. Dans les deux sessions jetables, le refus des cookies facultatifs a rendu accessibles les deux champs, un clic a donné le focus au premier champ et le formulaire est resté accessible après rechargement. Aucune saisie d’identifiants. Le parcours connecté reste à vérifier.

## Contre-vérification après réinstallation

Les trois exécutables installés correspondent aux empreintes de la compilation locale qui inclut les corrections de ciblage et de service workers. Pour distinguer une installation différente de sources modifiées depuis la compilation, exécuter `python3 -B scripts/candidate.py --compare-installed` depuis le dépôt. Le [guide](../guide.md#préparer-la-machine) décrit les résultats.

Les fenêtres Genez et Brave ont été lancées successivement sur un écran virtuel avec des profils jetables. La taille extérieure de 1 280 × 874 donne des zones utiles différentes selon les barres du navigateur. Les sites peuvent fournir des variantes différentes. Les temps ci-dessous sont des observations ponctuelles sous priorité réduite.

| Parcours public | Genez avec le moteur réinstallé | Brave |
| --- | --- | --- |
| [Facebook](https://www.facebook.com/) | En Standard et Équilibré, refuser les cookies facultatifs donne accès au formulaire. Un clic sur le premier champ puis Tab place le curseur dans le mot de passe. Après rechargement en Standard, le choix reste enregistré. La zone du code QR est blanche. Une mesure distincte relève un canevas de 300 × 150 pixels entièrement transparent dans une boîte de 220 × 220. En Lecture filtrée, une page d’erreur du site remplace le formulaire. | Refus, formulaire, Tab et rechargement fonctionnent. Présentation différente à gauche, sans carte QR comparable. |
| [Spotify](https://open.spotify.com/search/jazz) | En Standard, la zone de résultats vide à 5 s contient le genre et quatre morceaux à 11 s. Les filtres Morceaux et Artistes changent l’adresse et la liste. En Équilibré, saisir « blues » à la place de « jazz » change le chemin et les résultats. | Même genre et mêmes quatre morceaux pour « jazz ». Une demande d’installation de Widevine a été laissée sans suite. |
| [Instagram](https://www.instagram.com/) | Le dialogue affiche les choix de cookies. | Les choix apparaissent aussi. |
| [SoundCloud](https://soundcloud.com/discover) | En Standard, « Reject all » puis « Sign in » ouvrent la boîte de connexion. Le champ accepte le focus. Une réouverture juste après fermeture a demandé un second clic. | Panneau de consentement visible. Brave propose aussi Widevine. |
| [X](https://x.com/) | La carte de téléchargement de l’application chevauche les choix de cookies. | Même chevauchement. |

Les refus de cookies concernent uniquement les sessions jetables de Facebook et SoundCloud. Aucun compte n’a été utilisé. L’authentification, les fournisseurs de connexion externes et la lecture protégée restent à vérifier. La présence d’un résultat Spotify dans le document ne suffit pas à valider sa visibilité. Lors d’une visite à 1 280 × 820, la zone des résultats est devenue visible entre 8,2 et 9,0 secondes, avant la mesure géométrique.

Après reconstruction des deux composants, le [formulaire direct de Facebook](https://www.facebook.com/login/) en Standard s’ouvre après refus des cookies facultatifs. Le curseur apparaît dans le premier champ puis Tab active le mot de passe. Le carré du code QR reste blanc, y compris sur cette adresse.

Le bouclier indique le profil actif indépendamment des réglages en attente. Sur les fenêtres assez larges, la barre d’adresse signale les restrictions qui risquent d’empêcher la connexion. L’utilisateur garde le choix du profil. Le navigateur n’enregistre aucune modification à l’ouverture du panneau.

### Changement de site dans un onglet occupé

Essai séquentiel en rendu logiciel à 1 060 × 700, avec une construction de développement, la fonctionnalité `production` et le confinement actif. Après 12,5 secondes sur la recherche Spotify, le même onglet ouvre Facebook. L’inspecteur temporaire relève les réponses aux sondes, les changements de document et la mémoire résidente du processus Servo. Les messages des sites et le contenu du formulaire sont exclus.

Avant la correction du superviseur, deux passages sur deux ont fini par « JavaScript ne répond plus », environ six secondes après le changement de site. La sonde du document précédent restait en attente. Après correction, sur un passage, Facebook a répondu à trois sondes avant la réponse tardive de Spotify. Sur les deux passages de contrôle, le document Facebook répondait encore à une mesure après 22 secondes.

Le [superviseur](../../crates/genez-infrastructure/src/page_process/watchdog.rs) réserve le bit haut de l’identifiant des évaluations privées. Une navigation native demandée par Genez ou un nouveau chargement signalé par Servo retire la sonde en cours. Une réponse ou une erreur tardive de cette sonde est consommée sans créditer le nouveau document. Une suite de remplacements sans réponse valide conserve une échéance de 30 secondes depuis la première sonde retirée. Les changements d’adresse dans un même document par `pushState` ne réinitialisent pas ce suivi.

Le parent emploie la mesure RSS existante. Dès 512 Mio, le prochain `ping` demande au moteur de libérer les anciens documents lors des transitions suivantes, sans effacer les adresses. La limite d’arrêt à 1 536 Mio reste inchangée. Un retour peut recharger la page et perdre les saisies non enregistrées. Le moteur bloque la répétition d’un POST lors d’un retour à un document évincé.

| Pic RSS de Servo sur ce parcours | Spotify | Facebook |
| --- | ---: | ---: |
| Supervision corrigée, cache initial | 787 Mio | 1 247 Mio |
| Supervision corrigée, rétention réduite | 840 Mio | 1 152 Mio |

Un passage par réglage, avec des réponses de sites variables. Ces mesures ne permettent pas de prédire une économie moyenne.

Le [test d’historique sur serveur local](../../engines/genez-servo/tests/history_pressure_smoke.py) a vérifié la conservation du contexte après `pushState`, le rechargement d’un document évincé, le maintien du stockage de session et l’absence de renvoi du formulaire. Les huit scénarios de réactivité en Standard et le scénario `ui` en Équilibré ont réussi avec les nouveaux exécutables confinés.

## Modifications et méthode de vérification

### Accès aux ressources

Lors d’une visite du [dépôt Rust sur GitHub](https://github.com/rust-lang/rust), une mesure temporaire sur le parent initial a compté **56 refus d’ouverture au plafond de 24 connexions simultanées**, 27 ouvertures réussies et aucune erreur sur ces 27 tentatives. Chaque demande occupait un nouveau thread. [Le parent](../../crates/genez-infrastructure/src/site_service.rs) confie désormais le travail à un [groupe partagé](../../crates/genez-infrastructure/src/broker_pool.rs) de 16 threads, avec rotation par génération, retrait des demandes annulées et expiration après 5 secondes en file. Le groupe de quatre threads pour le profil filtré reste indépendant.

[Dans Servo](../../engines/genez-servo/vendor/servo-net/genez.rs), 12 appels d’ouverture peuvent occuper simultanément le canal privé. Une seconde borne limite à 256 les demandes admises par processus. Au-delà de 3 secondes d’attente d’un créneau, l’ouverture échoue. La tâche bloquante conserve son créneau jusqu’au retour, même si HTTP/2 réutilise entre-temps une connexion et annule la demande. Les limites de politique, de routage et d’accès local restent en vigueur.

L’[inspecteur](../../apps/genez-cli/src/web_health.rs) expose une mesure à la demande. Elle observe jusqu’à 256 liens CSS avec une adresse effective, 256 images et 16 dialogues ainsi que 32 boutons de dialogue dans le document principal. Seuls des compteurs bornés sont renvoyés. Une feuille associée peut être vide, une image différée peut encore manquer et une cible au centre ne prouve pas qu’un clic aboutira. Le test ignore les 14 liens de thème GitHub portant seulement `data-href`. Les cadres et les arbres fantômes ne sont pas parcourus.

```sh
genez-inspect --servo --protection standard --size 1024x680 --wait-ms 6000 --web-health https://github.com/rust-lang/rust
```

### Distinguer une attente d’un blocage

Le [superviseur](../../crates/genez-infrastructure/src/page_process.rs) horodate les réponses à réception complète. À expiration, il traite dans l’ordre les réponses déjà reçues à temps sur le canal concerné, en commençant par l’échéance la plus ancienne. Il conserve 10 secondes à l’ouverture, 5 pour le propriétaire Servo et 5 pour une capture. La limite du moteur reste de 1 536 Mio de RSS.

Le [suivi du script](../../crates/genez-infrastructure/src/page_process/watchdog.rs) attend une réponse corrélée. En navigation native, un `Pong` correspondant à une commande postérieure à la sonde permet d’attendre 12 secondes au total. Sans cette preuve de progression, la limite reste de 5 secondes. Des erreurs explicites de contexte indisponible pendant le chargement natif ont une limite propre de 30 secondes.

À partir de 5 secondes, la [vue de l’onglet](../../apps/genez-desktop/src/browser_view.rs) signale le retard récupérable et propose **Arrêter la page**. La session et la taille de l’image sont conservées. Les entrées vers le contenu sont suspendues. La reprise est automatique. Une panne persistante ferme le processus de la page et propose un rechargement manuel. Les tests de l’interface vérifient que le clic d’arrêt ne part pas au site et que l’écran d’expiration ne suggère pas de changer la sécurité.

### Dialogues

L’[ouverture modale HTML](https://html.spec.whatwg.org/multipage/interactive-elements.html#dom-dialog-showmodal) ajoute le dialogue à la [couche supérieure CSS](https://drafts.csswg.org/css-position-4/#top-layer). [Le document](../../engines/genez-servo/vendor/servo-script/dom/document/document.rs) conserve l’ordre d’ouverture. Cet ordre sert au focus, à [l’empilement](../../engines/genez-servo/vendor/servo-layout/display_list/stacking_context.rs), à la peinture et au [ciblage](../../engines/genez-servo/vendor/servo-layout/display_list/hit_test.rs). Fermer le dialogue, retirer `open` ou détacher le nœud libère la couche. Les panneaux CSS ordinaires et les dialogues ouverts avec `show()` gardent leur ordre habituel. Le fond `::backdrop`, l’accessibilité complète et les combinaisons avec plein écran ou animations demandent des contrôles distincts.

Les panneaux construits avec des éléments ordinaires et des rôles ARIA suivent les règles CSS de ciblage. [Stylo](../../engines/genez-servo/vendor/stylo/values/specified/ui.rs) ignorait la valeur `pointer-events: all` sur Servo. Un contrôle pouvait alors hériter de `none` du conteneur. Genez accepte désormais cette valeur et conserve les tests habituels de visibilité, de découpage et d’empilement des boîtes HTML. [MDN décrit cette valeur comme expérimentale en HTML](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Properties/pointer-events). Cette modification ne couvre pas les règles de géométrie des tracés SVG.

### Démarrage des applications et service workers

L’[interface de Servo](../../engines/genez-servo/vendor/servo-script-bindings/webidls/ServiceWorkerContainer.webidl) expose `register()` mais omet `ready`. [Le contrôleur](../../engines/genez-servo/vendor/servo-script/dom/serviceworker/serviceworkercontainer.rs) renvoie systématiquement `None`. Une application qui teste `'serviceWorker' in navigator` puis appelle `navigator.serviceWorker.ready.then(...)` peut donc interrompre son démarrage.

[Genez](../../engines/genez-servo/src/runtime.rs) garde cette API expérimentale masquée dans tous les profils. Les sites peuvent employer leur chemin de repli quand ils en proposent un. Les fonctions qui exigent un service worker, dont certains usages hors ligne, restent indisponibles. Les workers partagés et dédiés, les règles de cookies, CSP et CORS restent inchangés. Pour réactiver cette API, vérifier l’inscription, l’activation, le contrôle du document et la résolution de la promesse pour la bonne portée.

Sur Instagram, l’ancien moteur et la première construction locale laissaient un écran voilé. Une mesure temporaire relevait une erreur de type sur `ready` et `then`, aucun cadre, aucun dialogue identifié et un élément fixe plein écran sans descendant. Les 61 scripts externes avaient une entrée de performance, ce qui ne garantit pas leur exécution. Le test local de détection a échoué avant le changement et réussi ensuite. Le dialogue public s’est affiché dans les deux profils après le changement. Aucune modification du DOM du site ni sélection automatique d’un choix de confidentialité.

## Première campagne sur les sites publics avant réinstallation

Le paquet installé, un inspecteur local avec le moteur installé puis une construction locale des deux composants ont été distingués. Les essais sur les sources utilisent le profil Cargo de développement, la fonctionnalité `production` et le confinement actif. Le témoin est WebKitGTK dans un contexte temporaire isolé. Les visites sont séquentielles, à basse priorité et en rendu logiciel, généralement à 1 024 × 680. Pour Genez, l’attente de 6 secondes commence après détection d’un document interactif ou complet. Pour WebKit, 6,5 secondes après le début du document. La langue, les réponses des sites, les thèmes et le point de départ des mesures peuvent varier. Les durées ne permettent pas de classer les moteurs par rapidité.

| Page | Résultat observé |
| --- | --- |
| [GitHub](https://github.com/rust-lang/rust) | Le paquet affichait une navigation sans mise en forme. Avec les deux composants reconstruits, le dépôt, ses commandes et ses fichiers sont visibles comme dans WebKit. Les captures Standard et Équilibré sont identiques. Une mesure distincte donne 22 liens CSS associés sur 22 et 26 images avec une largeur non nulle sur 26. Plusieurs corrections du dépôt séparent ces versions. |
| [Wikipédia](https://fr.wikipedia.org/wiki/Rust_%28langage%29) | Article lisible dans le paquet et dans WebKit, avec de légères différences de typographie et de commandes. |
| [MDN](https://developer.mozilla.org/fr/docs/Web/HTML) | Article lisible avec le parent local et le moteur installé. 18 liens CSS associés sur 18. Le thème diffère du témoin. |
| [Reddit](https://www.reddit.com/r/rust/) | Fil lisible dans les trois essais. Bandeau de choix visible uniquement dans le témoin. Les icônes et les cartes diffèrent. |
| [Facebook](https://www.facebook.com/) | Le paquet et le moteur local affichent le dialogue avec les deux choix. Aucun clic. |
| [X](https://x.com/) | La carte QR chevauche les choix sur le paquet, le moteur local et WebKit. Le chevauchement reste visible dans la dernière construction à 1 280 × 820. La [connexion directe](https://x.com/i/flow/login) reste lisible sur le paquet. |
| [SoundCloud](https://soundcloud.com/discover) | Le moteur local affiche les choix de confidentialité et la commande de connexion en arrière-plan. Le clic de connexion reste à vérifier. |
| [Instagram](https://www.instagram.com/) | Voile sans choix dans le paquet. Les deux choix sont visibles dans WebKit et dans la dernière construction de Genez en Standard et Équilibré, avec deux captures identiques dans Genez. |
| [Spotify](https://open.spotify.com/search/jazz) | WebKit affiche le résultat « Jazz » avec le bandeau. Sur Genez, panneau de résultats vide à 6 et 14,7 secondes en Standard et Équilibré. Le dernier contrôle en Standard après modification des service workers reste vide à 6 secondes. |

Lors de deux visites avec une attente demandée de 20 secondes en Standard sur Spotify, le premier processus a été arrêté par la supervision JavaScript et le second a livré une image toujours vide dans la partie réservée aux résultats. Le thread de script était actif sur la seconde visite. À 1 280 × 820, le dernier contrôle après correction CSS reste vide à 16,6 secondes. La [catégorie Artistes](https://open.spotify.com/search/jazz/artists) n’affichait pas de liste à 6 secondes. Ces observations sur la construction de développement ne suffisent pas pour distinguer l’exécution d’un script, les calculs de style ou l’attente d’un service. Aucun élargissement de la limite au-delà de 12 secondes n’a été appliqué.

### Ciblage des commandes à 1 024 × 680

La mesure confronte le centre du rectangle de chaque commande dans la fenêtre à `elementFromPoint`. Le résultat est positif si le navigateur retourne le bouton ou un de ses descendants. Les dénominateurs comptent les rectangles dans la fenêtre, y compris les éléments masqués aux technologies d’assistance. Aucun clic sur les sites.

| Page | Profil | Avant la correction de `pointer-events: all` | Après |
| --- | --- | ---: | ---: |
| Instagram | Standard | 0/2 | 2/2 |
| Instagram | Équilibré | 0/2 | 2/2 |
| Facebook | Standard | 0/5 | 3/5 |
| SoundCloud Discover | Standard | Non mesuré | 3/3 |

Sur Facebook, deux des cinq rectangles appartenaient à des sous-arbres `aria-hidden="true"` lors du contrôle de géométrie. Les trois autres correspondaient aux emplacements du menu et des deux choix. Un résultat positif confirme le ciblage géométrique, sans vérifier l’exécution du gestionnaire d’événement. Sur SoundCloud la mesure porte sur le consentement, pas sur la connexion.

## Tests reproductibles

Le [diagnostic local](../../scripts/diagnose_responsiveness.py) réutilise le [lanceur de captures confinées](../../engines/genez-servo/tests/render_fixture.py). Il exige Pillow et un inspecteur avec protection de production active. Une seule page de 480 × 320 à la fois sur un port éphémère de `127.0.0.1`. Les couleurs matérialisent les assertions et les captures sont supprimées à la fin de chaque cas. Le serveur dort pendant les mesures de pause. La page n’exécute aucune boucle de calcul.

```sh
GENEZ_SERVO_RENDERER=software ionice -c 3 nice -n 19 python3 -B scripts/diagnose_responsiveness.py --binary target/debug/genez-inspect
GENEZ_SERVO_RENDERER=software ionice -c 3 nice -n 19 python3 -B scripts/diagnose_responsiveness.py --binary target/debug/genez-inspect --protection balanced
```

Ajouter `--case modal` ou un autre nom de cas pour isoler un contrôle. Les codes de sortie sont 0 pour la réussite, 1 pour un contrôle ou une capture en échec, 2 pour un diagnostic indisponible et 77 si les sockets locales sont interdites.

| Cas | Contrôle |
| --- | --- |
| `ui` | Défilement imbriqué, intersection, changement de taille, historique, focus et cible du dialogue. |
| `modal` | Les deux moitiés d’un bouton restent visibles et ciblées devant un bouton fixe. Le fond ne peut pas reprendre le focus. |
| `layers` | Deux dialogues ouverts dans l’ordre inverse du DOM, `z-index` extrêmes, fermeture, retrait de l’attribut et du nœud, puis dialogue non modal. |
| `burst` | 64 feuilles indépendantes apportent chacune une propriété CSS vérifiée dans le style calculé. |
| `features` | Un contexte sûr peut tester la présence des service workers et appeler `ready.then` si l’API est exposée. Aucune inscription. |
| `short`, `async`, `sync` | Réponse traitée et peinte après 1 seconde synchrone, 8 secondes asynchrones et 8 secondes synchrones. |

Sur le paquet du 25, les cas `ui` et `modal` perdaient le ciblage. Le bouton fixe masquait la moitié droite du bouton du dialogue et pouvait récupérer le focus. WebKit ciblait les deux moitiés. Le cas `sync` était tué après environ 6,44 secondes d’attente. `short` et `async` passaient. L’attente synchrone [bloque le script](https://developer.mozilla.org/en-US/docs/Web/API/XMLHttpRequest_API/Synchronous_and_Asynchronous_Requests) et isole la supervision. Elle ne démontre pas que les réseaux visités emploient cette technique.

Un essai séparé avec une réponse synchrone retenue 16 secondes s’est terminé après 14,08 secondes depuis le lancement, avec le message d’arrêt JavaScript à 12 secondes depuis la sonde. Cette limite reste indépendante du trafic d’images.

Les huit cas de rendu ont réussi en Standard puis en Équilibré. Ajouter `--case controls` pour tester séparément la mesure `--web-health` sur un dialogue natif et sur deux boutons d’un panneau CSS avec `pointer-events: none`. Les boutons demandent `pointer-events: all` et une boîte en recouvre un seul. Ce test échouait avant la prise en charge de `all`. Il passe depuis en Standard et en Équilibré.

Après la correction CSS, les six [contrôles réseau](../../engines/genez-servo/tests/web_compatibility_smoke.py) ont réussi. Ils couvrent les POST avec prévol CORS et les réponses JSON compressées en plusieurs parties, le retrait d’un cadre en Standard et en Équilibré ainsi que les rafales et les réponses lentes en Lecture filtrée. Les 134 tests Rust ciblés ont réussi. Le benchmark manuel du lecteur d’images, qui exige une machine au repos, n’a pas été exécuté.

Le [test du pointeur](../../engines/genez-servo/tests/modal_pointer_smoke.py) utilise le moteur de développement et un document fourni en mémoire. Il attend les pixels de l’image avant d’envoyer des commandes de pression et de relâchement. Il vérifie également la zone cliquable d’un bouton demandant `pointer-events: all` sur un fond transparent aux clics. Il contrôle les clics sur les deux moitiés d’un bouton modal, le blocage d’un bouton et d’un cadre derrière le dialogue, puis la réactivation des deux cibles à la fermeture. Un test préliminaire envoyant une entrée entre le changement du DOM et la présentation de l’image a perdu un clic sur le cadre. Le cas de transition instantanée reste à mesurer.

```sh
python3 -B engines/genez-servo/tests/modal_pointer_smoke.py .tooling/servo-target/debug/genez-servo
```

## Référence avant correction sur le paquet du 25 décembre

Le paquet installé Genez 1.0.0 utilise des exécutables datés du 25 décembre, protocole 3, politique 5, protection de production active. Le dépôt au commit `27d206f` du 26 décembre contient les [changements de profils, de cadres et de décompression](web-compatibility.md). L’inspecteur installé ne propose pas encore `--protection`. La version affichée seule ne permet donc pas de comparer les résultats.

Sept ouvertures publiques indépendantes via `genez-inspect --servo`, en Standard et rendu logiciel. Une seule page à la fois, sans profil personnel, action de consentement, saisie ni authentification. Le délai demandé commence après détection d’un document interactif ou complet par la [CLI](../../apps/genez-cli/src/main.rs). Il ne mesure pas le temps nécessaire pour pouvoir utiliser la page.

| Page | Fenêtre et attente demandée | Observation à la capture | Pic RSS échantillonné |
| --- | --- | --- | ---: |
| Facebook, accueil | 1 024 × 680, 6 s | Dialogue de cookies et choix visibles. La suite du parcours reste à vérifier. | 762 Mio |
| Instagram, accueil | 1 024 × 680, 6 s | Formulaire visible derrière un voile sombre, aucun choix visible au premier plan. | 592 Mio |
| Instagram, accueil | 1 280 × 820, 9,5 s | Même voile, logo au centre. | 649 Mio |
| Instagram, `/accounts/login/` | 1 280 × 820, 9,5 s | Capture identique octet par octet à l’accueil de même taille. | 643 Mio |
| X, accueil | 1 024 × 680, 6 s | La carte QR masque une partie des deux boutons du bandeau de cookies. | 728 Mio |
| X, [connexion directe](https://x.com/i/flow/login) | 1 024 × 680, 6 s | Champ et options visibles sans chevauchement, à taille et durée identiques à l’accueil. | 753 Mio |
| X, connexion directe | 1 280 × 820, 9,5 s | Champ et options visibles également. | 740 Mio |

Les sept captures ont abouti. **Aucune n’a reproduit le message exact « Servo ne répond plus ».** Une image ne confirme ni la réception des clics, ni le chargement du fil après connexion. Les mesures ne couvrent pas le rendu matériel du bureau. Les pages, les langues et les bandeaux peuvent varier selon la session. La [liste publiée par X](https://help.x.com/en/using-x/x-supported-browsers) ne mentionne pas Servo. Elle n’explique pas le chevauchement observé.

Le pic additionne l’inspecteur et ses descendants toutes les 250 ms, avec double comptage possible des pages partagées. Les essais ont été limités à trois processeurs logiques à faible priorité, avec arrêt prévu au-delà de 1 Gio observé, sous 6 Gio de mémoire disponible, en cas de pression d’entrées-sorties persistante ou après 27 s. Aucun seuil atteint. Cela ne permet pas d’écarter un problème mémoire pendant une session prolongée.

Pour retrouver une base comparable sur le paquet du 25, utiliser **Standard** si la politique souhaitée le permet. L’ancien Équilibré restreint les requêtes applicatives. Les sources conservent cet ancien choix sous le nom **Lecture filtrée** et proposent séparément **Équilibré** interactif. Garder les règles personnalisées et les données de l’utilisateur. Aucune migration implicite.

## Points à vérifier avant diffusion

* Refaire les parcours avec les exécutables optimisés de même révision, puis avec l’accélération matérielle. L’inspecteur ne couvre pas toute l’interface de bureau.
* Vérifier les changements d’onglet et les clics pendant les transitions. Mesurer séparément la réception de commande, l’exécution du script et la présentation de l’image, y compris les actions sans image suivante.
* Reprendre les [tests de recherche Spotify et de connexion SoundCloud](web-compatibility.md) et les [cadres imbriqués](embedded-frames.md). Distinguer une réponse HTTP manquante, un échec JavaScript, un délai d’initialisation et une erreur de composition avant toute modification supplémentaire.
* Réserver l’authentification, les choix de cookies, les publications et les parcours privés à une session de test autorisée. Ne conserver ni contenu de console ni jetons, corps de réponses, cookies ou textes saisis.
