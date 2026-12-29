# Qualification locale de Genez sous Ubuntu 26.04 LTS x86-64

## Démarrer et vérifier le candidat

Exécuter les commandes à la racine du projet provisionné, avec le compte utilisateur habituel. Le lancement ordinaire ouvre les profils. Le diagnostic examine les quatre rôles sans ouvrir de profil.

```sh
sh scripts/build-browser.sh
./target/debug/genez --version
./target/debug/genez --diagnostics --json
python3 -B scripts/check_worker_exit.py ./target/debug/genez-inspect
./target/debug/genez
```

Le contrat de production est `GZ/3/6/production`. Pour autoriser la navigation, le diagnostic doit annoncer `production: true`, `protection: "Active"` et `navigation: true`. Si le contrôle échoue, relever `failed_role` et `error_kind`, vérifier les fichiers du moteur, les sockets Unix, Landlock ABI 6 et seccomp. Le démarrage sur le pilote propriétaire NVIDIA exige en plus la synchronisation des threads fournie par [Landlock ABI 8](https://docs.kernel.org/userspace-api/landlock.html). Si la sonde échoue, la sélection automatique conserve le GPU système. Le bouton **Réessayer** relance la vérification. La présence de répertoires DRM ou audio indique uniquement ce que le système expose.

L’installation sous `target/debug/` utilise la copie correspondante du moteur sous `.tooling/servo-target/debug/`. Le script de compilation compare les sources avant et après le travail de Cargo puis enregistre les empreintes des trois copies installées, des dépendances verrouillées et des bibliothèques locales dans `.tooling/browser-build.json`. Chaque contrôle vérifie ce fichier. Après une modification de ces entrées ou une opération qui modifie les exécutables, relancer la compilation avant de qualifier le nouveau candidat. Une modification des scripts de qualification seule change l’empreinte des rapports.

Conserver le projet, les chemins locaux de lancement, le moteur et le répertoire de bibliothèques ensemble. Éviter les compilations ordinaires dans les répertoires de ce candidat pendant les mesures. Les commandes de développement du [guide pratique](../guide.md#inspecter-et-développer) indiquent des répertoires séparés. La [procédure de publication](../release.md) permet de préparer et de contrôler un paquet Ubuntu local. Le dépôt APT et la signature officielle sur machine isolée restent à mettre en place.

Le [test de fermeture](../../scripts/check_worker_exit.py) lance une démo locale à la fois, sans profil personnel. Il vérifie la fermeture ordinaire, l’arrêt forcé de l’inspecteur et l’arrêt forcé avec un moteur préalablement suspendu. Il identifie l’enfant direct de chaque essai par un descripteur Linux `pidfd`. Le moteur doit avoir disparu au plus tard deux secondes après la sortie de l’inspecteur. Un moteur survivant fait échouer le contrôle et le test l’arrête.

## Contrôles indépendants

Le lanceur nécessite Python 3.11 ou ultérieur. Chaque invocation présente son dossier sous `.tooling/qualification/<empreinte>/`. L’empreinte regroupe sources, scénarios, fichiers de verrouillage, trois exécutables et bibliothèques du répertoire local. Les mesures d’une autre empreinte sont exclues. Une relance remplace le statut du contrôle dès son démarrage et conserve les anciens dossiers. Un arrêt brutal peut laisser un rapport bloqué. Chaque étape terminée écrit un `report.json` et une copie de synthèse.

| Commande | Effet |
| --- | --- |
| `python3 -B scripts/qualify.py inventory` | Inventaire CycloneDX, empreintes et modèle JSON de revue |
| `python3 -B scripts/qualify.py targeted` | Tests ciblés du confinement, des caches, de la télémétrie, de l’audio et des règles de qualification |
| `python3 -B scripts/qualify.py audit` | Analyse des dépendances et des correctifs en local |
| `python3 -B scripts/qualify.py regression` | Suite étendue sur demande, avec compilations de test séparées |
| `python3 -B scripts/qualify.py production` | Vérification des rapports, puis du confinement si toutes les pièces sont présentes |

Le dernier contrôle ne lance aucune campagne. Le code de sortie 1 et `BLOCKED` signalent une pièce manquante ou un contrôle négatif. Un succès indique uniquement que les critères locaux définis ici sont remplis. Les attestations physiques et la revue restent sous la responsabilité de leurs auteurs. Les empreintes détectent les modifications accidentelles. Un utilisateur ayant accès en écriture au dossier pourrait remplacer les preuves et les empreintes.

### Audit et inventaire

Les outils `cargo-audit` et `cargo-deny` sont cherchés dans `.tooling/audit-bin` et le PATH. La base locale [RustSec](https://rustsec.org/) doit être propre et dater d’au plus sept jours. La préparer une seule fois si elle est absente, puis l’actualiser avant un nouvel audit.

```sh
git clone --depth 1 https://github.com/RustSec/advisory-db.git .tooling/advisory-db
git -C .tooling/advisory-db pull --ff-only
python3 -B scripts/qualify.py audit
```

Une copie externe de la base peut être désignée avec `audit --db CHEMIN`. La comparaison avec les archives verrouillées du navigateur, de Servo et de gen-cypher s’effectue localement. Toute vulnérabilité signalée, version retirée connue de l’index Cargo local ou alerte de sûreté mémoire classée `unsound` bloque la validation. Le contrôle des retraits dépend de la fraîcheur de l’index local. Les dépendances non maintenues et les doublons sont consignés pour examen. Le fichier `deny.toml` fixe la liste des licences admises pour ce contrôle local. Une redistribution exige une revue des licences et des obligations propres aux dépendances natives.

Le contrôle compare aussi le SHA-256 de SpiderMonkey, reconstruit les correctifs de Servo et du groupe de dépendances de l’hôte à partir des archives Cargo et vérifie le code du module MSE. Le SBOM inclut des dépendances facultatives, de test et de construction, les exécutables, des polices et des paquets natifs installés. Il ne prouve pas que toutes les bibliothèques inventoriées sont chargées. La revue indépendante doit couvrir notamment les bibliothèques dynamiques, pilotes, codecs, correctifs locaux, accès au coffre et chemins de communication entre processus.

### Régressions sur demande

L’étape `secret-service` utilise `dbus-run-session`, `gnome-keyring-daemon` et `secret-tool`. Elle migre une clé fictive, rouvre le coffre dans une seconde session puis vérifie la suppression de l’entrée après effacement autorisé. Le dossier personnel et les deux dossiers d’exécution sont temporaires. Le rapport enregistre l’empreinte SHA-256 du client et exige trois résultats positifs, un pour chaque session et un pour leur supervision. Sur une machine de compilation, `GENEZ_TEST_SECRET_TOOL` peut désigner le chemin absolu du client extrait du paquet Ubuntu `libsecret-tools` pour ce seul essai. Le navigateur installé utilise toujours `/usr/bin/secret-tool`.

Prévoir de l’espace pour `.tooling/qualification-tests`, le cache Cargo, l’outil de compilation Rust local, le moteur natif, les plugins GStreamer, les outils image/vidéo et les permissions de sockets locales. La comparaison pixel par pixel exige la référence antérieure `.tooling/validation/render-2026/transforms/before/manifest.json` et les fichiers RGBA associés, avec le même moteur de rendu llvmpipe LLVM 22.1.2. L’empreinte SHA-256 du manifeste attendu est `4f4029542eb37a2e83a0120b1be85dc25a7369f57bb7ddf1d92a12536a2b0e87`. Conserver cette référence avec les fichiers de test locaux.

Le cas historique de décodage français lit par défaut `.tooling/qualification-fixtures/encoding.html` et `encoding.headers`. Il vérifie une réponse publique anonyme de Google France en ISO-8859-1 contenant « Recherche avancée », précédée d’une redirection UTF-8. Conserver les octets originaux et uniquement les lignes de statut HTTP et Content-Type. Les variables `GENEZ_TEST_HTML_FIXTURE` et `GENEZ_TEST_HEADERS_FIXTURE` acceptent aussi les chemins absolus des deux captures. Ne pas utiliser de données authentifiées.

La suite vérifie le formatage, les ressources graphiques, les tests Rust et Python, Clippy en développement et en production, les intégrations Servo et 30 passages CORS isolés. Les tests ignorés par défaut utilisent des sorties isolées. Les scénarios fonctionnels s’exécutent en développement et les quatre mesures de rendu avec des exécutables de test optimisés du profil `browser`. Le [script de qualification](../../scripts/qualification_checks.py) définit les seuils de la suite. Deux contrôles vérifient que les sondes de confinement écartent les fichiers hérités et que les canaux explicitement transmis restent utilisables. Les mesures de texture et de clics hors écran excluent la présentation physique. Le test des signatures WebCrypto couvre l’export et l’import JWK puis le rejet d’un message modifié. Les tests autonomes du moteur utilisent un exécutable de développement et un son simulé. Le candidat reste soumis à sa politique de production. Une dépendance absente, un dépassement de délai ou une sortie de test ignoré avec le code 77 bloque la suite. Les journaux détaillés restent locaux.

### Vérifier les appels sans périphériques réels

Les paquets Ubuntu du [guide](../guide.md#installer-les-prérequis) fournissent les modules Qt. Lancez ces contrôles depuis la racine du dépôt avec un compte ordinaire. Le test Chromium exige la disponibilité du bac à sable et des sockets locales. Les variables de test et le profil temporaire restent dans le sous-shell.

```sh
(
  set -eu
  work=$(mktemp -d)
  trap 'rm -rf -- "$work"' EXIT
  export HOME="$work" XDG_RUNTIME_DIR="$work/run" XDG_DATA_HOME="$work/data"
  export XDG_CONFIG_HOME="$work/config" XDG_CACHE_HOME="$work/cache"
  mkdir -m 700 "$XDG_RUNTIME_DIR"
  unset DBUS_SESSION_BUS_ADDRESS
  export GENEZ_TEST_WEBENGINE=1
  cd apps/genez-desktop/webengine
  python3 -B tests/test_policy.py
  python3 -B tests/test_pipe.py
  python3 -B tests/test_engine.py
)
```

Le [scénario WebRTC](../../apps/genez-desktop/webengine/tests/rtc.js) relie deux pairs locaux sans serveur de signalisation, STUN ou TURN. Les entrées sont les périphériques fictifs Chromium. Les transformations natives en Worker chiffrent puis déchiffrent les paquets Opus avec WebCrypto AES-GCM et une clé de test temporaire. WebCodecs décode des échantillons en mémoire. Un lecteur créé à l’arrivée de la piste distante doit avancer sans nouveau clic, sortie coupée. La vidéo traverse les deux transformations et un canal de données mesure un aller-retour. Les tests couvrent aussi la fermeture du tube, la commande d’affichage des permissions, le refus d’un certificat non fiable, l’origine, les notifications et le dialogue de sélection d’écran avec une liste factice. Ils vérifient le refus suivi d’une nouvelle demande, le rechargement à la même adresse, le premier plan, les demandes combinées, la révocation et la séparation entre le test local du micro et le site.

Pour contrôler le parcours GenSpeak, saisir l’adresse publique dans la barre d’adresse en Standard avec une route directe. Vérifier l’ouverture unique, y compris lorsque la page remplace `/` par `/canal`. Fermer la fenêtre d’appel puis vérifier que l’onglet propose **Ouvrir GenSpeak**. Refaire le test avec une invitation fictive et vérifier que la fenêtre attend le clic. La fermeture de l’onglet doit la fermer.

Dans un salon privé avec deux sessions autorisées et des micros fictifs, faire entrer le second participant au moins cinq secondes après le premier. Pour chaque niveau de protection proposé, vérifier le niveau actif des deux côtés, les compteurs WebRTC d’émission et de réception, l’augmentation des échantillons et de l’énergie audio reçus ainsi que la progression des lecteurs. Des paquets reçus peuvent coexister avec un lecteur en pause. Garder les liens, les noms de salons, les identifiants et les données de signalisation hors des rapports publics.

Vérifier séparément l’audibilité, les périphériques physiques, les permissions GeoClue, le partage depuis le portail Wayland et la coupure effective à la fermeture. Ces propriétés ne sont pas déduites du test local.

## Comparer le rendu des pages web

Après la compilation de production, ces tests utilisent le moteur Standard
de l’inspecteur. Ils demandent Python 3, Pillow avec prise en charge WebP et
l’accès local à `127.0.0.1`. Une sortie 77 indique que le test n’a pas pu
démarrer. Les fichiers PNG intermédiaires sont supprimés à la fin de chaque
capture. La commande suivante s’exécute à la racine du dépôt.

```sh
(
  set -e
  export GENEZ_SERVO_RENDERER=software GENEZ_AUDIO_SINK=fakesink
  for test in render_parity viewport_metrics media_features responsive_images lazy_images media_preload
  do
    python3 -B "engines/genez-servo/tests/${test}_smoke.py" --production ./target/debug/genez-inspect
  done
)
```

Le même ensemble accepte le chemin d’un processus Servo de développement
sans `--production`. Ce mode vérifie aussi le zoom, le défilement et le
redimensionnement de la même fenêtre. Pour confronter les résultats à un
autre navigateur, ouvrir la [grille de référence](../../engines/genez-servo/tests/fixtures/flex-and-svg.html)
à 640 × 820 pixels CSS, au zoom 100 % et au rapport de pixels 1. Attendre
la mutation différée avant la capture. Les 64 cases et les couleurs ont
des résultats attendus déterministes. Les glyphes sont contrôlés par leur
présence pour tenir compte des polices installées.

Pour une page publique, utiliser un profil vierge, la même langue, le même
thème et la même taille de page dans les deux navigateurs. Vérifier les
dimensions et positions des éléments stables avant de comparer des pixels.
Une bannière de consentement, une expérience A/B ou un fil personnalisé
peuvent fournir deux documents différents. Ne pas publier les captures qui
contiennent des données de compte, des identifiants de session ou des codes QR.

## Trois essais réservés à l’opérateur

**Lancer soi-même une seule commande à la fois sur la machine correspondante.** Ni la compilation, ni la CI, ni le contrôle global ne lancent ces essais. Il faut une session graphique active sans mise en veille, du son, un accès aux compteurs de ses propres processus dans `/proc`, FFmpeg avec VP8 et Vorbis, GStreamer avec les décodeurs associés et `fdsink`, ainsi que `pw-cat` ou `pacat`. Régler le volume avant le départ. Garder la fenêtre visible sans y intervenir pendant la mesure.

| Configuration | Commande pour 24 h continues |
| --- | --- |
| GPU intégré Intel ou AMD | `python3 -B scripts/qualify.py endurance --configuration integrated` |
| GPU dédié AMD ou NVIDIA | `python3 -B scripts/qualify.py endurance --configuration dedicated` |
| Rendu logiciel | `python3 -B scripts/qualify.py endurance --configuration software` |

Sur une machine hybride, choisir d’abord le GPU dans les réglages de la session ou au moyen du sélecteur du pilote, par exemple `DRI_PRIME=1` avec Mesa si cette valeur désigne le GPU souhaité. Le nom de la configuration décrit le résultat attendu. Le lanceur refuse un repli logiciel lors d’un essai matériel. Il relève les identifiants PCI du nœud de rendu vu par Servo et demande confirmation de la classe du GPU à l’opérateur. Deux GPU identiques ou des nœuds ambigus ne valident pas la matrice. Une répétition facultative avec `--minutes 5` produit un rapport séparé, exclu de la qualification.

Chaque essai ouvre un profil temporaire isolé et un serveur HTTP local sur `127.0.0.1` avec port éphémère. Le navigateur conserve son confinement. Les fichiers vidéo sont générés dans un répertoire temporaire privé. La durée d’une campagne est de 288 cycles de cinq minutes. Une interruption ou une mise en veille invalide la continuité.

| Temps dans le cycle | Activité |
| --- | --- |
| 2 à 64 s | Page animée, défilement, clics et interactions |
| 65 à 124 s | Vidéo VP8/Vorbis, Web Audio, MediaSource VP8, pause, recherche et reprise, WebGL 1 et 2 |
| 125 à 154 s | Téléchargement local de 49 152 octets et ouverture de 24 onglets en respectant l’admission mémoire |
| 155 à 229 s | Alternance des pages actives |
| 230 à 299 s | Contrôle du transfert, fermeture des autres onglets et retour à une page |

Le nombre d’onglets diffère du nombre de moteurs vivants. Les emplacements supplémentaires restent vides si la capacité est atteinte. Le fichier `samples.jsonl` conserve toutes les cinq secondes les compteurs d’activité, tailles et types de surface, statistiques de présentation, pertes de traces, RSS, PSS, descripteurs, threads, processus et temps CPU cumulé en ticks. Les mesures agrégées incluent les descendants présents au relevé. Un événement très bref peut échapper au sondage. Les délais mesurés entre entrée et présentation sont des indicateurs de l’application. La mesure physique du changement à l’écran reste distincte.

À l’import et lors de la décision finale, le lanceur relit le journal ligne par ligne et recalcule les indicateurs. Il exige une chronologie continue jusqu’au relevé terminal des 24 h, 288 cycles complets, le confinement, les données du moteur et les compteurs mémoire. Toute différence avec le résumé ou avec l’empreinte enregistrée bloque la validation.

L’analyse compare les médianes de la phase de retour à une page, de 255 à 295 s, au deuxième et au dernier cycle. La croissance maximale admise est le plus grand de 64 Mio et 10 % pour la PSS, ou de huit unités et 10 % pour les descripteurs et threads. Le nombre de processus ne doit pas augmenter de plus de 10 %. Un blocage du scénario, une fin anticipée, une erreur de page, une absence de média ou une perte du confinement interrompt l’essai. Conserver le rapport et le dernier échantillon pour le diagnostic.

### Validation physique

Chaque essai terminé produit `hardware.template.json`. Le dupliquer **hors du dossier de mesures** et renseigner uniquement les vérifications réellement effectuées. Vérifier la lisibilité et la fluidité sur écran, l’audibilité, Web Audio, la vidéo, MSE, le changement de position, l’arrière-plan, la reprise et l’arrêt à la fermeture. Le repère blanc et l’impulsion audio à chaque seconde permettent de mesurer la dérive au moyen d’une capture externe synchronisée. Renseigner la valeur absolue maximale en millisecondes. Relever les cadences et la latence p95 au moyen d’un instrument externe en 1080p et en 4K. Documenter la méthode, la configuration, les pilotes, la fréquence d’écran, les valeurs brutes et la version de référence mesurée dans les mêmes conditions.

Les seuils locaux retenus sont les suivants.

| Mesure | Matériel | Logiciel |
| --- | ---: | ---: |
| Images/s minimales en 1080p | 58 | 50 |
| Images/s minimales en 4K | 55 | 50 |
| Entrée vers image, p95 maximal | 50 ms | 80 ms |
| Dérive audio/vidéo maximale | 80 ms | 80 ms |

Les deux résolutions exigent aussi une régression de cadence et de latence d’au plus 5 % et aucune régression majeure. En l’absence d’une référence comparable, laisser la qualification en attente.

```sh
python3 -B scripts/qualify.py hardware --configuration integrated --evidence releve.json --report mesures.pdf
```

Répéter l’import avec les valeurs `dedicated` et `software` et les documents associés. Pour déplacer un essai d’une machine à une autre, conserver le dossier d’exécution intact et sa synthèse JSON sous la même empreinte. Les machines doivent utiliser les mêmes exécutables et sources. Les données du profil habituel ne sont pas nécessaires. Le rapport physique doit rester lié à l’identifiant de l’essai qu’il complète.

### Revue indépendante et décision

Le réviseur indépendant complète une copie de `review.template.json` produite par `inventory`. Il indique les risques critiques et élevés encore ouverts et les régressions majeures. Importer son compte rendu dans un fichier distinct de son attestation, comme pour les mesures physiques. Les pièces complémentaires sont référencées par leur SHA-256. Conserver séparément les originaux et vérifier l’identité du signataire.

```sh
python3 -B scripts/qualify.py review --evidence revue.json --report revue.pdf
python3 -B scripts/qualify.py production
```

Pour communiquer les résultats, transmettre les synthèses JSON des essais et les observations. En cas d’échec, préciser la phase et l’heure du problème. Ne transmettre aucune clé ni aucun coffre utilisateur.
