# Journal des versions

## v2.2.0

- Le navigateur et l’inspecteur utilisent désormais la [politique de confinement 6](docs/implementation/browser-runtime.md#confinement-linux). Si leur superviseur disparaît, Linux arrête les processus Servo associés, y compris un moteur suspendu. Les installations 2.2.0 qui indiquent encore « politique 5 » nécessitent une réinstallation du paquet corrigé.
- Le navigateur, l’inspecteur, le processus `genez-servo` et le paquet Ubuntu partagent la version du [manifeste principal](Cargo.toml). L’installateur vérifie le nom, la version et l’architecture inscrits dans le paquet avant de lancer APT.
- Au démarrage, Genez teste le partage d’images et le rendu WebGL 1 et 2 avant de sélectionner un GPU dédié. Il écarte la combinaison de carte et de pilote NVIDIA qui provoquait un arrêt de Servo à l’ouverture de Facebook.
- Les améliorations de [navigation interactive](docs/implementation/interactive-sites.md) portent sur le chargement simultané des ressources, le ciblage des clics dans les dialogues et la reprise des onglets ralentis.

Certaines compilations locales portant le numéro 1.0.0 intégraient déjà ces corrections de navigation. Après la [mise à jour](docs/guide.md#mettre-à-jour-et-désinstaller), vérifiez la version avec `genez-explorer --version` et les exécutables avec `python3 -B scripts/candidate.py --compare-installed` depuis le dépôt qui a servi à la compilation.

## v1.0.0

Première version source préparée pour GitHub sous [GNU GPL version 3 uniquement](LICENSE). Cible de validation Ubuntu 26.04 LTS x86-64. Le numéro identifie les sources et les exécutables. La [qualification complète du navigateur](docs/implementation/qualification.md) reste distincte.

### Navigation

- Interface Linux en français, profils locaux, onglets horizontaux ou latéraux et groupes colorés.
- Servo 0.7.0, SpiderMonkey et WebRender. Routes directes, proxy ou interface VPN par onglet, cookies séparés par profil et par route.
- Stockage local XGEN v7, restauration de session, favoris, inspection des requêtes et téléchargements.

### Protection des profils

- Le trousseau Secret Service protège la clé d’installation. Au premier accès, Genez relit et vérifie la nouvelle enveloppe XGEN v7 avant le remplacement atomique de l’ancienne clé locale.
- Une phrase secrète de 15 à 256 caractères peut remplacer le schéma. Les nouveaux profils protégés se reverrouillent après cinq minutes d’inactivité par défaut.
- Un catalogue manquant bloque l’ouverture du coffre existant. Les saisies inachevées expirent et les essais de déverrouillage et de configuration de l’effacement global partagent un délai progressif.
- Le paquet Ubuntu dépend de `libsecret-tools`. Après migration, inclure le trousseau dans la sauvegarde et conserver le secret de chaque profil.

### Stabilité et distribution

- Démarrage commun des processus du bureau et de l’inspecteur. Rejet des combinaisons de binaires de versions ou de politiques différentes avant installation.
- En cas de saturation de la file des pages, les événements d’audit préservent les résultats en attente.
- Le lecteur multimédia attend les propriétés des deux pistes avant d’annoncer les métadonnées d’une vidéo avec son.
- La commande `--license` affiche la licence du navigateur et de l’inspecteur. Le format 3 du manifeste signé couvre également la licence et les notices.
- Préparation depuis un clone, compilation hors ligne, paquet Ubuntu local, lanceur de bureau, inventaire CycloneDX et somme SHA-256.
- Contrôles de cohérence des versions, des liens, des fichiers privés et des correctifs.

### Mise à niveau

Le projet et la commande installée prennent le nom `genez-explorer`. Les exécutables `genez` et `genez-inspect`, les répertoires XDG `genez` et le protocole `GZ/3/5/production` sont conservés. [Sauvegarder le coffre et l’apparence](docs/guide.md#sauvegarder-un-profil) avant de migrer un ancien profil. La conversion XGEN v3 vers v7 est à sens unique.

### Limites connues

IndexedDB, WebRTC, WebGPU et la lecture protégée DRM/EME restent indisponibles. Les codecs et accélérations dépendent du système. La signature de diffusion, le dépôt APT, la revue indépendante et les campagnes matérielles de longue durée restent à réaliser.
