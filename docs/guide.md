# Guide pratique de genez-explorer

[Présentation](../README.md) · [English guide](guide.en.md) · [Architecture](architecture.md) · [Qualification Linux](implementation/qualification.md)

La cible est Ubuntu 26.04 LTS x86-64, sous Wayland ou X11 avec OpenGL. Exécutez le navigateur avec votre compte habituel. Pour la v2.2.0, commencez par les sources. Si vous disposez d’un paquet, passez à [l’installation avec APT](#installer-le-paquet-ubuntu).

> [!IMPORTANT]
> Le navigateur utilise [Secret Service via `secret-tool`](https://manpages.ubuntu.com/manpages/noble/man1/secret-tool.1.html). Lancez-le dans votre session graphique avec un trousseau persistant, par exemple GNOME Keyring. APT installe `libsecret-tools` avec le paquet. [Sauvegardez votre ancienne installation](#sauvegarder-un-profil) avant la migration automatique de la clé au premier accès.

## Préparer la machine

### Obtenir les sources

Sur GitHub, choisissez **Code → Download ZIP**, extrayez l’archive et ouvrez un terminal dans le dossier contenant `Cargo.toml`. Pour utiliser Git, exécutez ces commandes.

```sh
git clone https://github.com/ogensec/genez-explorer.git
cd genez-explorer
```

Le clone suit la branche principale. Pour reconstruire une version publiée, sélectionnez son tag dans GitHub ou utilisez `git switch --detach v2.2.0` dans un clone propre une fois le tag disponible.

### Installer les prérequis

Prévoyez une connexion pour la préparation, plusieurs Gio d’espace libre pour le moteur et les caches et du temps pour la première compilation. Installez [Rust avec rustup](https://rustup.rs/) puis ouvrez un nouveau terminal dans le dossier. Le fichier `rust-toolchain.toml` sélectionne Rust 1.99.1. Python 3.11 ou ultérieur est requis. Les paquets Ubuntu suivants couvrent le bureau, le [moteur Servo](https://book.servo.org/building/linux.html), le son, la vidéo et la création du paquet.

```sh
sudo apt update
sudo apt install build-essential ca-certificates curl git python3 cmake pkg-config patch \
  clang-21 libclang-21-dev libfontconfig-dev libfreetype-dev libegl-dev libgl-dev \
  libosmesa6-dev libx11-dev libxi-dev libxrandr-dev libxcursor-dev libxkbcommon-dev \
  libwayland-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-base gstreamer1.0-plugins-good ffmpeg dpkg-dev fontconfig libsecret-tools gnome-keyring \
  python3-pyqt6.qtwebengine libqt6positioning6-plugins geoclue-2.0
rustc --version
cargo --version
```

### Préparer les dépendances

Depuis le dossier qui contient `Cargo.toml`, préparez les dépendances avant la première compilation.

```sh
python3 scripts/prepare_browser.py
```

La préparation télécharge les dépendances verrouillées des trois espaces Cargo et [SpiderMonkey](https://github.com/servo/mozjs/releases/tag/mozjs-sys-v153.3.0-1). Elle vérifie son SHA-256, contrôle les sources GStreamer modifiées et construit la bibliothèque MSE. Le cache par défaut se trouve dans `.tooling/`. Sur un poste déjà préparé, `python3 scripts/prepare_browser.py --offline` vérifie ce parcours sans téléchargement. Les en-têtes et bibliothèques du système sont utilisés par défaut. Un environnement local préexistant est pris en charge par le [script du moteur](../engines/genez-servo/dev-local.sh).

## Compiler et lancer

```sh
sh scripts/build-browser.sh --clean
./target/debug/genez --version
./target/debug/genez --diagnostics --json
./target/debug/genez
```

Le profil Cargo `browser` et la fonctionnalité `production` s’appliquent aux trois exécutables. Le script vérifie les versions, les rôles et le contrat de production avant leur installation. Le dossier `debug/` désigne le chemin de lancement historique. Pour économiser de la mémoire, utilisez `GENEZ_BUILD_JOBS=1 sh scripts/build-browser.sh`. La valeur par défaut est 2. Conservez l’arborescence suivante pour un lancement depuis les sources.

| Chemin local | Rôle |
|---|---|
| `target/debug/genez` | Interface du navigateur |
| `target/debug/genez-inspect` | Inspection et captures en ligne de commande |
| `.tooling/servo-target/debug/genez-servo` | Processus de rendu Web |
| `.tooling/servo-sysroot/` | Bibliothèque MSE et éventuelles bibliothèques locales |
| `.tooling/browser-build.json` | Empreintes des sources, exécutables et bibliothèques |

L’option `--clean` libère les intermédiaires de compilation et les caches de tests gérés par le projet. Si vous développez le navigateur, omettez cette option pour accélérer la compilation suivante. Ne nettoyez pas le projet pendant une autre compilation. Pour relire la [GPLv3](../LICENSE), utilisez `./target/debug/genez --license` ou `./target/debug/genez-inspect --license`.

Pour installer cette compilation, créez le paquet local non signé et lancez le script depuis la racine du projet. Le script sélectionne la version définie dans `Cargo.toml`. Il vérifie la somme SHA-256, le nom, la version et l’architecture sur la copie temporaire du paquet dans `/tmp`. Le compte `_apt` peut ainsi lire le paquet sans accès à votre dossier personnel. La copie est retirée à la fin de la commande, même en cas d’échec d’APT. Seule l’installation du paquet demande les droits administrateur.

```sh
python3 -B scripts/package_deb.py &&
sh scripts/install-ubuntu.sh &&
genez-explorer --version &&
python3 -B scripts/candidate.py --compare-installed
```

La dernière commande compare les trois exécutables de `/usr/lib/genez-explorer` et les sources du dépôt aux empreintes de la dernière compilation locale. Elle ne lance aucun programme de navigation et n’ouvre aucun profil. Deux compilations différentes peuvent porter le même numéro de version.

- Si tous les champs valent `true`, ces trois fichiers et les sources correspondent à la compilation enregistrée.
- Si seul `sources_match_build` vaut `false`, les sources ont changé. Réinstaller le même paquet ne les intégrera pas. Recompilez puis recréez le paquet.
- Un programme marqué `false` manque ou diffère de la compilation locale. Vérifiez le paquet installé et le chemin du lanceur. La commande renvoie 1 en cas d’écart et 2 si la comparaison est impossible.

Ce contrôle nécessite `.tooling/browser-build.json`. Il ne vérifie ni la provenance d’un paquet téléchargé ni les bibliothèques système.

Pour ajouter aussi un raccourci sur votre bureau, utilisez `sh scripts/install-ubuntu.sh --desktop` à la dernière étape. Le script détecte le dossier Bureau avec `xdg-user-dir` et conserve un éventuel raccourci existant. Si Ubuntu le demande, faites un clic droit sur le raccourci et choisissez **Autoriser le lancement**. La session graphique doit prendre en charge les icônes de bureau.

Le diagnostic s’exécute sans ouvrir de profil. Pour le contrat `GZ/3/6/production`, vérifiez que `production` et `navigation` valent `true` et que `protection` vaut `"Active"`.

Si `genez-explorer --version` affiche encore « politique 5 », fermez toutes les fenêtres et réinstallez le paquet corrigé avec `sh scripts/install-ubuntu.sh`. Le numéro de version reste 2.2.0. La politique 6 ajoute la fermeture automatique des moteurs en cas d’arrêt brutal du navigateur. Les processus déjà démarrés utilisent encore leur ancienne politique.

Une fois l’installation terminée, ouvrez **Genez Explorer** depuis le menu des applications ou lancez `genez-explorer` sans `sudo` dans votre session graphique. APT ne lance pas le navigateur automatiquement.

## Installer le paquet Ubuntu

Dans [Releases](https://github.com/ogensec/genez-explorer/releases), ouvrez la version voulue. Pour la v2.2.0, les noms attendus sont `genez-explorer_2.2.0_amd64.deb` et `genez-explorer_2.2.0_amd64.deb.sha256`. Les liens **Source code** contiennent les sources. Si aucun paquet n’est proposé, passez à la [compilation](#préparer-la-machine).

Placez les deux fichiers dans le même dossier. Ouvrez un terminal dans ce dossier. Vérifiez la provenance du paquet avant installation. La somme SHA-256 détecte un fichier altéré par rapport au fichier de contrôle. Elle ne prouve pas l’identité de l’éditeur.

```sh
sha256sum --check genez-explorer_2.2.0_amd64.deb.sha256 &&
  sudo apt install ./genez-explorer_2.2.0_amd64.deb
genez-explorer --version
genez-explorer --license
genez-explorer --diagnostics --json
genez-explorer
```

Ouvrez le menu des applications et recherchez **Genez Explorer**. Un clic droit sur son icône permet de l’ajouter aux favoris du dock Ubuntu. Le navigateur démarre sur le sélecteur de profils. La commande historique `genez` fonctionne toujours. L’inspecteur s’appelle `genez-inspect`.

### Mettre à jour et désinstaller

Avant la mise à jour, fermez les fenêtres et [sauvegardez vos profils](#sauvegarder-un-profil). Reprenez les commandes de vérification et d’installation avec le nouveau nom de fichier. Il n’existe pas de canal de mise à jour automatique du projet. Pour retirer le paquet en conservant les profils et les téléchargements, utilisez `sudo apt remove genez-explorer`. Si vous avez ajouté un raccourci personnel sur le bureau, vous pouvez le mettre à la corbeille.

## Dépannage

| Symptôme | Vérification |
|---|---|
| `cargo` ou `rustc` introuvable | Fermez puis rouvrez le terminal après rustup. Lancez `rustc --version` à la racine. |
| Un paquet de développement manque | Vérifiez les dépôts Ubuntu activés, notamment Universe pour OSMesa. Relancez la préparation. |
| Archive manquante, empreinte incorrecte ou Cargo hors ligne | Déplacez l’archive signalée hors du cache si elle est corrompue. Relancez `python3 scripts/prepare_browser.py` avec le réseau. |
| Compilation interrompue | Vérifiez l’espace disponible puis relancez avec une seule tâche. Sans `--clean`, Cargo réutilise les dépendances compilées. |
| APT affiche `couldn't be accessed by user '_apt'` | Pour un paquet local, cet avis concerne la lecture du fichier `.deb`. Vérifiez l’installation avec `dpkg-query -W -f='${Status}\n' genez-explorer`. Si le résultat est `install ok installed`, ouvrez `genez-explorer` dans votre session graphique. Conservez les permissions du dossier personnel. |
| Trousseau indisponible | Ouvrez votre session graphique, déverrouillez le trousseau et vérifiez que `libsecret-tools` et le fournisseur Secret Service sont installés. Cliquez sur **Réessayer**. Si l’entrée a disparu, restaurez le trousseau associé. Gardez les fichiers du coffre intacts. |
| Catalogue XGEN manquant | Fermez Genez. Conservez une copie des fichiers restants et [restaurez une sauvegarde cohérente](#sauvegarder-un-profil) avec son trousseau. Ne supprimez ni `vault.info` ni `vault.key`. |
| Navigation suspendue | Relevez `failed_role` et `error_kind`. Vérifiez le moteur, les sockets Unix, Landlock et seccomp avec le [diagnostic Linux](implementation/qualification.md#démarrer-et-vérifier-le-candidat). Ne désactivez pas le confinement. |
| Servo s’arrête à l’ouverture d’un site sur un ordinateur à deux GPU | Fermez Genez puis lancez `GENEZ_AUTO_OFFLOAD=0 genez-explorer`. Ce réglage conserve le GPU du système pour cette session. La sélection automatique vérifie le partage d’images et WebGL sur une page locale. |
| Écran vide ou accélération indisponible | Essayez `GENEZ_SERVO_RENDERER=software genez-explorer` et vérifiez OSMesa. |
| Site ou vidéo incompatible | Vérifiez le mode de protection, la route, les [formats et plugins GStreamer](audio.md) et les [limites Web](engine.md). |

Pour un signalement, donnez la version, les actions nécessaires et le résultat attendu. Gardez les adresses privées et données du profil hors des captures et des journaux envoyés. [Politique de sécurité](../SECURITY.md)

## Prendre en main le navigateur

### Choisir la langue

Cliquez sur l’icône du profil pour ouvrir **Profils et paramètres → Affichage → [Langue de l’interface](validation/tabs/settings-dark.png)**. Dans le lanceur, ouvrez **Paramètres du profil** et dépliez **Affichage**. Sélectionnez **Français** ou **English**. Pour revenir au français depuis l’anglais, ouvrez **Profiles and settings → Display → Interface language → Français**.

Genez mémorise le choix pour tous les profils dès le clic. Le bouton **Appliquer** concerne les couleurs. Vos onglets, vos favoris et les langues que les sites peuvent lire restent inchangés. Une fenêtre d’appel déjà ouverte conserve sa langue jusqu’à sa fermeture.

### Créer et protéger un profil

Créez un profil au démarrage. Ouvrez **Paramètres du profil → Chiffrement XGEN v7** pour ajouter une protection personnelle.

- **Choisir une phrase secrète** ouvre deux saisies masquées. Utilisez entre 15 et 256 caractères, par exemple plusieurs mots tirés au hasard. Les espaces et la casse comptent. Le collage depuis un gestionnaire de mots de passe est possible. Confirmez avec le bouton ou Entrée.
- **Configurer un schéma** demande de relier 6 à 16 points sur une grille 4 × 4, puis de répéter le tracé. Au démarrage, relâchez le geste dans la grille pour le valider. Pour des points séparés ou le clavier, utilisez **Déverrouiller**.

Une méthode remplace l’autre. Conservez votre secret en lieu sûr. Sans lui, Genez ne peut pas récupérer le profil. Le déverrouillage revient à la sélection des profils. Cliquez sur **Démarrer** pour naviguer.

Genez efface les saisies de secret inachevées après cinq minutes sans interaction, même si vous avez désactivé le verrouillage du profil. Après une erreur, attendez de 1 à 32 secondes avant de réessayer. Ce délai concerne aussi la validation du profil pour configurer l’effacement global.

**Verrouillage après inactivité** est réglé à cinq minutes pour un profil nouvellement protégé. Les choix vont de 1 à 60 minutes et incluent **Désactivé**. Les profils déjà protégés conservent leur réglage enregistré, y compris zéro. Si plusieurs profils sont déverrouillés dans la fenêtre, le délai actif le plus court ferme les pages et reverrouille tous les profils protégés. Le délai s’applique aussi au lanceur et inclut la veille sous Linux.

Le **schéma d’effacement global** reste facultatif. Sa configuration demande le secret de chaque profil protégé. Au démarrage, relâcher ce tracé dans une grille de déverrouillage efface immédiatement tous les profils de cette installation, puis redémarre le navigateur. Les phrases secrètes ne déclenchent jamais cette action. Désactivez l’effacement global avant de remplacer le dernier schéma principal par une phrase. Les fichiers téléchargés et les copies externes subsistent.

### Fermer Genez

Quand vous fermez la fenêtre, [l’écran d’enregistrement](validation/language/saving-fr-dark.png) masque la page. Genez quitte automatiquement après confirmation de la sauvegarde. Si [l’enregistrement échoue](validation/language/retry-fr.png), choisissez **Réessayer** ou **Revenir au navigateur**. La touche **Échap** permet aussi de revenir au navigateur.

### Organiser les onglets

Cliquez avec le bouton droit sur **+**, sur une zone libre de la barre du haut ou sous les onglets latéraux. Choisissez **En haut**, **À gauche** ou **À droite**. Genez conserve cette position pour le profil. En mode latéral, les outils passent en haut et le bouton **Accueil** ouvre ou retrouve un onglet d’accueil.

Faites glisser un onglet pour le déplacer. Son [menu contextuel](validation/tabs/menu-dark.png) permet de créer un groupe, de choisir un groupe existant ou de fermer cet onglet. Un clic droit sur le nom d’un groupe permet de le modifier, de le replier ou de le dissocier en gardant ses onglets ouverts. **Rouvrir l’onglet fermé** est grisé si la session ne contient aucun onglet à restaurer ou si la limite d’onglets est atteinte.

Au clavier, placez le focus sur un onglet, un groupe ou **+** et appuyez sur **Maj+F10**. Utilisez **↑** et **↓** pour parcourir les commandes, **Début** et **Fin** pour atteindre les extrémités, puis **Entrée** ou **Espace** pour valider. **Échap** referme le menu.

Lorsque le zoom d’une page diffère de 100 %, son pourcentage apparaît à droite de l’adresse si la place le permet. Cliquez dessus ou appuyez sur **Ctrl+0** pour rétablir 100 %.

| Action | Raccourci Linux |
|---|---|
| Sélectionner la barre d’adresse | `Ctrl+L`, `Alt+D`, `F6`, `Ctrl+K` ou `Ctrl+E` |
| Ouvrir ou retrouver l’accueil | `Alt+Début` |
| Ouvrir un onglet | `Ctrl+T` |
| Fermer un onglet | Clic central sur l’onglet, `Ctrl+W` ou `Ctrl+F4` pour l’onglet actif |
| Passer à l’onglet suivant | `Ctrl+Tab` ou `Ctrl+Page suivante` |
| Passer à l’onglet précédent | `Ctrl+Maj+Tab` ou `Ctrl+Page précédente` |
| Sélectionner un onglet par sa position | `Ctrl+1` à `Ctrl+8`, `Ctrl+9` pour le dernier |
| Déplacer l’onglet actif | `Ctrl+Maj+Page précédente` ou `Ctrl+Maj+Page suivante` |
| Ouvrir le menu d’un onglet qui a le focus | `Maj+F10` |
| Ouvrir un lien en arrière-plan | Clic central ou `Ctrl+clic` |
| Ouvrir un lien au premier plan | `Ctrl+Maj+clic` ou `Maj+clic central` |
| Revenir en arrière | Bouton latéral Précédent ou `Alt+←` |
| Avancer | Bouton latéral Suivant ou `Alt+→` |
| Actualiser | `Ctrl+R` ou `F5` |
| Chercher dans la page | `Ctrl+F` ou `F3`, puis `Échap` pour fermer |
| Résultat suivant | `F3`, `Ctrl+G` ou `Entrée` dans le champ de recherche |
| Résultat précédent | `Maj+F3`, `Ctrl+Maj+G` ou `Maj+Entrée` dans le champ de recherche |
| Zoom de la page | `Ctrl+molette` sur la page, `Ctrl++` ou `Ctrl+-`. `Ctrl+0` revient à 100 % |
| Faire défiler horizontalement | `Maj+molette` sur une page plus large que la fenêtre |
| Ajouter un favori | `Ctrl+D` |
| Afficher l’historique ou les téléchargements | `Ctrl+H` ou `Ctrl+J` |
| Rouvrir un onglet de l’historique de session | `Ctrl+Maj+T` |
| Afficher ou masquer le dernier panneau | `Ctrl+Maj+B` |
| Basculer en plein écran | `F11` |

Les boutons latéraux suivent l’historique de l’onglet actif. Ils restent sans effet pendant la manipulation d’un onglet, dans un panneau ou dans une boîte de dialogue. Le zoom de la page reste compris entre 50 % et 300 %. Il conserve la taille des commandes de Genez.

### Organiser les favoris

Utilisez **Ctrl+D** ou l’étoile pour enregistrer la page courante. Une deuxième activation retire le favori. Ouvrez **Favoris**, puis cliquez sur le crayon pour modifier le nom, l’adresse ou les étiquettes. Séparez les étiquettes par des virgules ou sélectionnez celles proposées. Chaque favori accepte jusqu’à huit étiquettes de 24 caractères.

Le filtre **Toutes les étiquettes** propose aussi **Sans étiquette**. Combinez-le avec une recherche sur le nom, l’adresse ou une étiquette. La maison place le site en tête de liste. Les huit premiers favoris apparaissent sur l’[accueil](validation/tabs/left-dark.png).

Pour retrouver un favori depuis l’accueil, tapez une partie de son nom, de son adresse ou d’une étiquette dans le champ central. Genez cherche dans tous vos favoris, sur votre appareil, et affiche jusqu’à huit correspondances. Cliquez sur une carte pour ouvrir le site. **Tout afficher** ouvre la bibliothèque.

Dans le champ de recherche, **Échap** efface la saisie. **Entrée** ou la flèche lance la recherche sur le Web ou ouvre l’adresse saisie. Les raccourcis sous les favoris donnent accès à **Historique**, **Téléchargements** et **Confidentialité**.

Les onglets affichent l’icône du site dès sa réception. En Standard et Équilibré, si la page ne déclare aucune icône, Genez essaie aussi `/favicon.ico` sur son origine. Les profils plus restrictifs évitent cette requête automatique. Un favori sans icône la récupère lors de la visite de la page. Ouvrir les favoris ne contacte aucun site. Une icône est fournie par le site et ne garantit pas son identité.

### Lire les indicateurs du navigateur

Sous Linux, si la fenêtre est assez large, deux icônes indiquent les ressources utilisées par Genez et ses sous-processus. La **puce** indique la part de la capacité totale du processeur en pourcentage. La **barrette de mémoire** indique la RAM en Mio ou Gio. Survolez les valeurs pour connaître le nombre de processus et la méthode de mesure. Le relevé se fait toutes les trois secondes. Un tiret s’affiche en attendant la mesure. Le premier pourcentage nécessite deux relevés.

Après **cinq minutes en arrière-plan**, Genez peut libérer les caches graphiques
d’un onglet Servo au repos. Si la mémoire devient rare, il peut le faire dès
une minute. Un chargement, un transfert, une connexion WebSocket, un lecteur
multimédia ou un calcul soutenu retardent cette opération. Revenir sur l’onglet
relance le délai. La page conserve sa position, ses formulaires et son historique.
Le premier affichage peut demander un peu plus de travail pour recréer les textures.

Cette optimisation ne ferme aucun onglet et ne sauvegarde aucune copie de la page
sur disque. Fermer un onglet libère aussi son processus et sa place parmi les
pages actives. Les fenêtres d’appels dédiées restent indépendantes de ce mécanisme.

### Gérer les sessions et le réseau

- **Historique.** Désactiver l’interrupteur du panneau ferme les onglets du profil, efface les visites, les piles de navigation, les événements d’analyse et la session restaurable. Gérez les favoris et les cookies séparément.
- **Restauration.** Jusqu’à 24 adresses peuvent être conservées. Les pages sont chargées à la sélection. Les formulaires et le stockage Web temporaire ne sont pas restaurés. Certaines adresses peuvent contenir des informations privées.
- **Routes.** Définissez la route par défaut du profil, puis personnalisez-la dans le menu d’un onglet. Pour un VPN, établissez la connexion sous Linux avant de choisir son interface. Changez de route avant de commencer une saisie, car le changement ferme la page.
- **Cookies.** En Standard, la séparation se fait par profil et par route. Les cookies tiers sont partitionnés par site principal. Les nouveaux profils conservent par défaut les cookies datés jusqu’à expiration, au maximum 400 jours. Dans **Sécurité et confidentialité**, changez la durée de conservation ou effacez des cookies par domaine.
- **Temps réel.** Utilisez Standard ou Équilibré pour les applications WebSocket. Consultez les [règles du moteur](implementation/browser-runtime.md) si un site interactif échoue avec une protection renforcée.
- **Téléchargements.** Lancez un transfert depuis le menu d’un lien ou d’une image, ou saisissez l’adresse et un chemin absolu dans le panneau. Le gestionnaire suit la route de départ de l’onglet, sans cookies. Deux transferts de 1 Gio maximum chacun peuvent avancer simultanément.

### Appels et multimédia

1. Utilisez le profil **Standard** avec une connexion directe. Saisissez `https://genspeak.ogen-technologies.com/` dans la barre d’adresse. La fenêtre d’appel s’ouvre automatiquement si vos réglages sont compatibles. Si vous avez suivi une invitation ou repris un onglet, vérifiez l’adresse puis cliquez sur **Ouvrir GenSpeak**. Si Genez affiche **Autoriser cette session**, lisez les différences avant de confirmer. Ce choix vaut uniquement pour cette fenêtre. **Consulter sans appels** conserve la page dans Servo.
2. Entrez le nom du salon et votre pseudonyme dans la fenêtre d’appel. Gardez l’onglet source ouvert. Lorsque vous collez une invitation au formulaire, la barre d’adresse revient à l’adresse publique. Vérifiez la mention **invitation privée**. La fenêtre Qt WebEngine reçoit le lien complet après votre clic, avec ses propres cookies et son propre stockage temporaire.
3. Vérifiez le domaine indiqué par Genez avant d’autoriser le micro. Cette autorisation permet aussi la lecture audio sans nouveau clic, notamment lorsqu’une personne rejoint le salon plus tard. Vérifiez le niveau de protection indiqué par GenSpeak. La caméra, le partage d’écran avec sélection de source, la localisation et les notifications demandent aussi votre accord. Une demande peut combiner microphone et caméra. Ubuntu et le portail de bureau peuvent également demander un accord.
4. Cliquez sur **Couper et fermer** pour arrêter les accès et effacer la session. La fermeture de l’onglet source, sa navigation vers un autre document, le verrouillage du profil et l’effacement des données arrêtent également la fenêtre.

**Si Standard est déjà sélectionné**, conservez votre profil. Les langues et le User-Agent personnalisé sont repris. Lorsque le profil refuse JavaScript, les cookies ou le stockage Web, Genez demande un accord pour les utiliser temporairement dans la fenêtre GenSpeak. Il demande aussi confirmation si la plateforme ou le nombre de processeurs est personnalisé, ou si DNT ou GPC est activé. Les signaux de confidentialité sont transmis dans les en-têtes HTTP. Les valeurs visibles par JavaScript peuvent différer.

Si une restriction de site est signalée, ouvrez **Confidentialité du site** pour la consulter. Le menu contextuel de l’onglet affiche son accès réseau lorsqu’une route est configurée. Une connexion directe peut exposer votre adresse réseau. Genez ne change pas de route automatiquement.

Pour un autre site HTTPS, attendez la fin du chargement, choisissez **Menu → Appels et multimédia…** puis confirmez le domaine avec **Ouvrir**.

**WebRTC local** élargit la recherche de pairs aux interfaces du réseau local. Utilisez-le avant de rejoindre le canal si les deux appareils sont sur le même réseau et que la connexion échoue. Après accord, la page se recharge et des adresses locales peuvent être communiquées au site ou aux pairs. Pour rétablir la restriction, fermez la fenêtre.

Les notifications restent dans la fenêtre ouverte. La position dépend de GeoClue, des permissions système et des capteurs disponibles. Les sites qui imposent un changement de domaine, une fenêtre auxiliaire ou une connexion persistante peuvent échouer. Les profils renforcés, les routes proxy ou VPN d’onglet et les restrictions de site ne permettent pas cette ouverture. Gardez Qt WebEngine à jour avec Ubuntu.

#### Microphone et autorisations

Dans la fenêtre d’appel, ouvrez **Autorisations**. Depuis l’onglet GenSpeak ou le menu principal de Genez, **Gérer les autorisations** affiche le même panneau. Cette commande n’accorde aucun accès.

- **Avant un appel**, cliquez sur **Tester le micro · 5 s** et parlez. Genez cherche un signal sur l’entrée par défaut pendant cinq secondes au maximum. Le test reste local et s’arrête dès qu’un signal est détecté. Il n’autorise pas le site. Fermez le panneau avec **Masquer les autorisations**.
- **Si le micro est coupé ou le volume faible**, ouvrez les paramètres Ubuntu, puis **Son → Entrée**. Sélectionnez le bon micro, vérifiez la sourdine et le niveau, puis cliquez sur **Actualiser** dans Genez. Le pourcentage indique le réglage de l’entrée système par défaut. Il ne mesure pas l’intensité de la voix. Le site peut utiliser une autre entrée.
- **Pour parler**, cliquez sur **Rejoindre** dans GenSpeak. Sur un petit écran, faites défiler le formulaire pour dégager le bouton de la barre de navigation. Ramenez la fenêtre d’appel au premier plan, vérifiez le domaine puis choisissez **Autoriser sur cette page**. Vérifiez aussi que le micro est ouvert dans le salon.
- **Après un refus, un blocage ou une attente trop longue**, choisissez **Redemander** sur la ligne de l’appareil, puis relancez l’action sur le site. Genez attend une nouvelle demande. La boîte ne s’ouvre pas tant que le site ne sollicite pas le micro.
- **Bloquer** s’applique à cet appareil jusqu’à la fermeture de la fenêtre ou au choix de **Redemander**. Un accès accordé peut servir plusieurs fois sur le même document. **Retirer et recharger** ou **Bloquer et recharger** arrêtent tous les flux et interrompent l’appel. Rejoignez ensuite le salon pour reprendre. Un rechargement exige un nouvel accord.

Une demande combinée échoue si un des appareils est bloqué. Si la tentative interrompt aussi un micro déjà ouvert, cliquez sur **Redemander** pour le micro puis réactivez-le sur le site. L’indicateur décrit les droits accordés. Il ne prouve ni la capture ni la réception du son par les autres participants.

### Sauvegarder un profil

Fermez toutes les instances. **Avant la première ouverture de cette version**, conservez une sauvegarde chiffrée des données et de l’apparence. Une installation historique peut contenir la clé brute dans `vault.key`. Cette sauvegarde reste sensible après conversion.

Après la migration, prévoyez les trois éléments suivants pour une restauration.

1. Sauvegardez tout le répertoire `$XDG_DATA_HOME/genez` (par défaut `~/.local/share/genez`), y compris `vault.key` et `vault.info`.
2. Sauvegardez `$XDG_CONFIG_HOME/genez/appearance.xgen` (par défaut `~/.config/genez/appearance.xgen`) si le fichier existe.
3. Sauvegardez **le trousseau système qui contient l’entrée Genez Explorer** selon la procédure du fournisseur. Conservez son moyen de déverrouillage séparément. Vérifiez la restauration dans un environnement isolé avant de supprimer la source. Une archive du dossier Genez seul ne suffit plus.

Restaurez ces éléments ensemble, avec leurs permissions privées, avant de lancer Genez dans la session correspondante. Chaque profil protégé demande encore sa phrase ou son schéma. La perte du trousseau ou du secret personnel peut rendre les données irrécupérables.

Avant une migration depuis XGEN v3, conservez une sauvegarde intacte. Les anciennes versions ne savent pas lire les fichiers convertis. Consultez la [description du stockage XGEN v7](implementation/xgen-local-storage.md) pour les limites de protection et la procédure de migration.

## Adapter son espace de travail

| Besoin | Fonctionnement |
|---|---|
| Organiser jusqu’à 24 onglets | Placez-les en haut, à gauche ou à droite. Glissez un onglet ou un groupe pour le déplacer. Nommez, colorez et repliez les groupes. |
| Garder de la place pour le site | Réduisez la colonne aux icônes. Les outils passent en haut en mode latéral. Les panneaux s’ouvrent par-dessus la page. |
| Retrouver une page | Suggestions locales, favoris par profil, recherche dans la page, zoom, réouverture d’onglets et restauration à la demande. |
| Télécharger des fichiers | Deux transferts de 1 Gio maximum chacun peuvent avancer en parallèle. Ils empruntent la route de l’onglet sans transmettre ses cookies. |
| Utiliser des applications temps réel | En Standard et Équilibré, JavaScript, modules ES, Fetch/XHR, formulaires, WebSocket `ws://` et `wss://`, Web Workers et messages binaires. |
| Lire ou afficher des contenus riches | WebGL 1/2 selon le pilote, audio, vidéo, Web Audio et Media Source Extensions selon les bibliothèques et codecs GStreamer disponibles. |
| Personnaliser l’interface | Français ou anglais, thèmes clair et sombre, palette modifiable, réduction des animations et mode performance. |

## Choisir une protection

| Mode | Usage |
|---|---|
| **Standard** par défaut | Réseau natif Servo, JavaScript, cookies selon le profil, stockage Web temporaire par onglet et prise en charge des sites interactifs. |
| **Équilibré** | Sites interactifs, liste de domaines bloqués et option HTTPS uniquement. Par défaut, les cookies restent en session, le stockage Web est temporaire et DNT et GPC sont actifs. |
| **Lecture filtrée** | Ancien mode Équilibré de Servo. Requêtes de lecture contrôlées par Genez. Les cookies de page, POST, WebSocket, cadres et médias sont bloqués. |
| **Strict** | HTTPS obligatoire, hôtes tiers bloqués et lectures JavaScript limitées à la même origine. |
| **Verrouillé** | Consultation locale hors réseau, JavaScript désactivé. |

Dans Servo, les profils déjà enregistrés sous l’ancien mode Équilibré restent en **Lecture filtrée**. Pour activer les formulaires et les applications interactives, choisissez **Équilibré** dans **Sécurité et confidentialité**, puis **Enregistrer et relancer**. Passer des cookies persistants aux cookies de session efface les cookies enregistrés sur le disque pour ce profil. Standard suspend les règles de blocage personnalisées et les conserve pour le retour à un autre mode.

Pour vérifier le réglage appliqué, cliquez sur le **bouclier** à droite de la barre d’adresse. Le panneau affiche le profil de protection actif, même si d’autres réglages sont en cours de modification. Quand la place le permet, la barre d’adresse signale aussi les modes restrictifs, JavaScript désactivé ou les cookies refusés. Cliquez sur cette indication pour ouvrir les réglages. L’ouverture du panneau laisse la protection inchangée.

**XGEN v7** chiffre et authentifie les données locales du navigateur, dont les favoris, les sessions enregistrées, les cookies persistants et les identifiants de proxy. Le trousseau protège la clé d’installation. Une phrase secrète ou un schéma peut protéger chaque profil séparément. [Stockage, migration et sauvegarde](implementation/xgen-local-storage.md)

## Inspecter et développer

Les exemples suivants partent de la racine du dépôt. Après installation du paquet, remplacez `./target/debug/genez` par `genez-explorer` et `./target/debug/genez-inspect` par `genez-inspect`.

Pour isoler un problème graphique, essayez séparément la réduction des animations de l’interface et le rendu logiciel de Servo. La commande `--preview` génère une image de l’interface sans session interactive.

```sh
GENEZ_REDUCED_MOTION=1 ./target/debug/genez
GENEZ_SERVO_RENDERER=software ./target/debug/genez
./target/debug/genez --preview /tmp/genez-home.png --size 1774x887
```

Pour capturer un site dynamique avec Servo, choisissez la taille de la page avec `--size` et ajoutez un délai après le chargement du DOM avec `--wait-ms` (0 à 30 000 ms).

```sh
./target/debug/genez-inspect --demo
./target/debug/genez-inspect --servo https://example.com/
./target/debug/genez-inspect --servo --protection balanced https://example.com/
./target/debug/genez-inspect --servo --size 1360x820 --wait-ms 4000 --render-png /tmp/genez-demo.png --demo
./target/debug/genez-inspect --render-svg /tmp/genez-demo.svg --demo
```

Sur une machine préparée, utilisez des répertoires distincts pour travailler en développement sans écraser la version optimisée.

```sh
GENEZ_SERVO_TARGET_DIR="$PWD/.tooling/dev-engine" sh engines/genez-servo/dev-local.sh build
CARGO_TARGET_DIR="$PWD/.tooling/dev-host" sh scripts/dev-local.sh build --locked --offline -p genez-desktop -p genez-cli
GENEZ_SERVO_EXECUTABLE="$PWD/.tooling/dev-engine/debug/genez-servo" ./.tooling/dev-host/debug/genez
```

Pour nettoyer uniquement les compilations de test gérées par le projet, utilisez `sh scripts/clean-local.sh --tests-only`. Les [contrôles de qualification](implementation/qualification.md) et les [résultats historiques](validation.md) sont documentés séparément.
