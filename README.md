<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="apps/genez-desktop/assets/brand/signature-white.svg">
    <img alt="Genez" src="apps/genez-desktop/assets/brand/signature-black.svg" width="195">
  </picture>
  <br>
  <strong>Explore without the noise.</strong>
</p>

<p align="center">
  <strong>Français</strong> · <a href="README.en.md">English</a> ·
  <a href="docs/guide.md">Installation et utilisation</a> ·
  <a href="docs/README.md">Documentation</a> · <a href="CONTRIBUTING.md">Contribuer</a>
</p>

# genez-explorer

**Choisissez comment chaque onglet se connecte au Web.**

Ouvrez votre intranet via un VPN et consultez une documentation publique en accès direct, dans la même fenêtre. En mode Standard, chaque profil conserve des cookies distincts pour chaque route.

Genez est un navigateur pour Linux écrit en Rust. Son moteur Web repose sur **Servo, SpiderMonkey et WebRender**.

**[v2.2.0](CHANGELOG.md)** · Ubuntu 26.04 LTS x86-64 · Wayland ou X11 · Interface en français et en anglais · [GNU GPLv3](LICENSE)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/validation/tabs/left-dark.png">
  <img src="docs/validation/tabs/left-light.png" alt="Accueil de genez-explorer avec les groupes Travail et Personnel dans une colonne à gauche" width="100%">
</picture>

[Onglets en haut](docs/validation/tabs/top-dark.png) · [Menu contextuel](docs/validation/tabs/menu-dark.png) · [Colonne à droite](docs/validation/tabs/right-light.png) · [Vue compacte](docs/validation/tabs/compact-dark.png) · [Paramètres](docs/validation/tabs/settings-light.png)

## Télécharger et lancer

> [!IMPORTANT]
> Une session Linux avec un trousseau **Secret Service** persistant est requise. Avant la première ouverture d’une ancienne installation, [sauvegardez vos profils](docs/guide.md#sauvegarder-un-profil). Genez migre automatiquement la clé locale vers une enveloppe XGEN v7 liée au trousseau.

**Pour compiler la v2.2.0, utilisez les sources du projet.** Installez les [prérequis Ubuntu et Rust](docs/guide.md#installer-les-prérequis). Vous pouvez ensuite cloner le dépôt ou choisir **Code → Download ZIP** sur GitHub. Avec le ZIP, ouvrez le dossier extrait contenant `Cargo.toml` et passez directement à la préparation.

```sh
git clone https://github.com/ogensec/genez-explorer.git
cd genez-explorer
```

```sh
python3 scripts/prepare_browser.py
sh scripts/build-browser.sh --clean
./target/debug/genez --diagnostics --json
./target/debug/genez
```

La préparation télécharge les dépendances. La compilation utilise le cache local. L’option `--clean` libère les fichiers intermédiaires après installation et conserve les trois exécutables optimisés. Vérifiez que le diagnostic indique `"protection":"Active"` et `"navigation":true`. En cas de blocage, consultez le [dépannage](docs/guide.md#dépannage).

Le [guide du paquet Ubuntu](docs/guide.md#installer-le-paquet-ubuntu) explique comment installer une version distribuée en `.deb` ou [créer votre propre paquet](docs/guide.md#compiler-et-lancer). La qualification et la signature des binaires officiels restent en attente.

## Première session

Pour changer de langue, ouvrez **Profils et paramètres → Affichage → [Langue de l’interface](docs/validation/tabs/settings-dark.png)**. Choisissez **Français** ou **English**. Le changement est immédiat et commun à tous les profils. Les langues envoyées aux sites restent inchangées.

Dans **Paramètres du profil → Chiffrement XGEN v7**, choisissez une phrase secrète de 15 à 256 caractères ou un schéma de 6 à 16 points. Par défaut, Genez reverrouille un profil nouvellement protégé après cinq minutes d’inactivité.

1. **Créez un profil** et ouvrez-le. Utilisez **Ctrl+L** pour saisir une adresse et **Ctrl+T** pour ouvrir un deuxième onglet.
2. **Choisissez la route** par clic droit sur l’onglet. Vous pouvez utiliser une connexion directe, un proxy HTTP CONNECT ou SOCKS5, ou une interface VPN déjà active sous Linux. Un changement de route ferme la page courante.
3. **Organisez les onglets** en groupes nommés et colorés. Un clic droit sur **+** ou dans la zone libre de la barre du haut permet de placer les onglets en haut, à gauche ou à droite. Les groupes servent au rangement. Le profil et la route déterminent le partage des cookies.
4. **Retrouvez vos favoris** depuis l’accueil. Enregistrez une page avec **Ctrl+D**, puis tapez son nom, son adresse ou une étiquette dans le champ central d’un nouvel onglet. Cliquez sur sa carte pour la rouvrir.
5. **Inspectez le trafic** dans le panneau Analyse, ou lancez `./target/debug/genez-inspect --demo` pour examiner une page locale sans réseau.

[Raccourcis](docs/guide.md#prendre-en-main-le-navigateur) · [Modes de protection](docs/guide.md#choisir-une-protection) · [Sauvegarde et migration](docs/guide.md#sauvegarder-un-profil) · [Captures en ligne de commande](docs/guide.md#inspecter-et-développer)

> [!WARNING]
> Le schéma d’effacement global est facultatif. Si vous le configurez, le tracer au déverrouillage supprime immédiatement **tous les profils locaux de cette installation** et leurs clés, sans confirmation. Sauvegardez vos données avant une migration XGEN v3 vers v7.

## Compatibilité

Le mode Standard prend en charge JavaScript, les modules ES, Fetch, WebSocket et les Web Workers. WebGL, l’audio et la vidéo dépendent des pilotes et des codecs GStreamer disponibles. Les onglets Servo n’exposent pas IndexedDB, WebRTC, WebGPU ni la lecture protégée par DRM/EME.

Pour [passer un appel](docs/guide.md#appels-et-multimédia), saisissez `https://genspeak.ogen-technologies.com/` en **Standard** avec une connexion directe. Si Genez affiche **Autoriser cette session**, vérifiez les différences indiquées avant de confirmer. Rejoignez le salon dans la fenêtre d’appel et autorisez le micro. Pour une invitation, cliquez sur **Ouvrir GenSpeak**. Sur les autres sites HTTPS, choisissez **Menu → Appels et multimédia…**.

| Pour aller plus loin | Ressources |
| --- | --- |
| Comprendre le navigateur | [Architecture Rust](docs/architecture.md) · [Moteur Web](docs/engine.md) · [Audio et vidéo](docs/audio.md) |
| Examiner les garanties et les limites | [Sécurité](docs/security.md) · [Validation](docs/validation.md) · [Performances](docs/performance.md) |
| Participer au projet | [Contributions et tests](CONTRIBUTING.md) · [Feuille de route](docs/roadmap.md) · [Signalement privé](SECURITY.md) |

## Licence

Le code original de genez-explorer est distribué sous la [GNU General Public License, version 3 uniquement](LICENSE) (`GPL-3.0-only`). Les [composants tiers](THIRD_PARTY.md) conservent leurs licences. La commande `./target/debug/genez --license` affiche la licence complète hors ligne.
