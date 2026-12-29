# Publier genez-explorer

[Accueil](../README.md) · [Contributions](../CONTRIBUTING.md) · [Qualification Linux](implementation/qualification.md)

Ce guide sépare la mise à disposition du code source de la diffusion d’un navigateur compilé. Aucun des scripts locaux ne pousse sur GitHub.

## Préparer les sources

1. Vérifier le propriétaire et le nom du dépôt cible. Les liens publics visent `https://github.com/ogensec/genez-explorer`. Utiliser un dépôt GitHub vide pour une première publication indépendante. Ne jamais y importer un ancien historique qui contient des données privées.
2. Contrôler les adresses d’auteur et les objets de **toutes les branches et étiquettes à publier**. Préférer une adresse GitHub de confidentialité pour les contributions. En cas de secret déjà exposé, le révoquer ou le renouveler avant de traiter les anciennes copies.
3. Vérifier la [GNU GPL version 3 uniquement](../LICENSE) (`GPL-3.0-only`) dans les manifestes Cargo du projet et les [licences et ressources](../THIRD_PARTY.md), les images et les archives de tests. Lire les modifications et leurs notices. Les empreintes de test autorisées par `check_public.py` correspondent uniquement aux fichiers de compatibilité connus et à la clé TLS factice livrée par Servo.
4. Prendre `workspace.package.version` dans le [manifeste racine](../Cargo.toml) comme référence. Le titre du commit ne détermine pas la version. Aligner les paquets `genez-*` des trois espaces Cargo et leurs dépendances exactes, y compris celles des manifestes modifiés sous `engines/genez-servo/vendor/`. Conserver les versions amont de Servo et Gen Cypher. Vérifier le contrat de processus indépendamment.
   Avec les archives Cargo en cache, régénérer le correctif et actualiser les trois verrous sans compiler.

   ```sh
   (
   set -e
   python3 -B engines/genez-servo/vendor_patch.py --write
   for manifest in Cargo.toml engines/genez-servo/Cargo.toml gen-cypher/Cargo.toml
   do
     sh scripts/dev-local.sh tree --offline --workspace --depth 0 --manifest-path "$manifest"
   done
   )
   ```

   Relire les différences pour écarter toute mise à jour involontaire d’une dépendance tierce. Mettre à jour le [journal](../CHANGELOG.md), les pages d’accueil, les guides, les indications de sécurité et les exemples du présent document. Conserver les numéros des résultats historiques.
5. Exécuter les [tests](../CONTRIBUTING.md#développer-et-tester) et les vérifications ci-dessous dans le dépôt de publication. Les analyses de motifs ne remplacent ni la relecture ni une recherche de secrets couvrant toutes les anciennes copies.

```sh
git status --short --branch
git remote -v
git diff --check
git diff --cached --check
git log --all --format='%an <%ae> | %cn <%ce>' | sort -u
python3 -B scripts/check_public.py --history
python3 -B -m unittest discover -s scripts
python3 -B scripts/verify-design-system.py
```

Le contrôle Git nécessite un clone complet. Il analyse les fichiers actuels et les objets accessibles par les références locales. Il ne modifie aucun commit. Avant toute publication, vérifier aussi les fichiers indexés, les éventuels sous-dépôts et les informations visibles dans les captures.

## Configurer GitHub

- Activer le [signalement privé des vulnérabilités](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/report-privately) et vérifier le lien depuis [SECURITY.md](../SECURITY.md).
- Protéger `main`, limiter les droits des workflows à la lecture et demander les contrôles `contracts` et `validate` avant fusion. Les workflows de pull request utilisent les machines hébergées par GitHub.
- Le contrôle natif facultatif est réservé au lancement manuel depuis `main` sur un runner isolé `genez-native`. Fournir `GENEZ_TOOLING`, Rust, les archives Cargo d’origine, les bibliothèques et les pilotes nécessaires. Utiliser un environnement éphémère sans secret et réservé aux révisions relues.
- Après validation des sources et revue du commit, créer le tag correspondant, par exemple `v2.2.0`. Le workflow [Rust](../.github/workflows/rust.yml) refuse un tag incohérent et prépare les archives des sources aux formats TAR.GZ et ZIP, `sbom.cdx.json` et `SHA256SUMS` comme artefact GitHub Actions. Il ne crée pas de Release et ne signe aucun fichier.

## Vérifier le paquet Ubuntu

Depuis un clone propre sur Ubuntu 26.04 x86-64, installer les [prérequis](guide.md#installer-les-prérequis). Conserver le cache et le répertoire de travail privés. Les journaux, captures brutes et résultats de qualification peuvent contenir des chemins locaux.

```sh
python3 scripts/prepare_browser.py
sh scripts/build-browser.sh
./target/debug/genez --diagnostics --json
./target/debug/genez --servo --smoke-test
python3 -B scripts/check_worker_exit.py target/debug/genez-inspect
python3 -B engines/genez-servo/tests/websocket_smoke.py target/debug/genez-inspect --production
python3 -B scripts/package_deb.py
(cd dist && sha256sum --check genez-explorer_2.2.0_amd64.deb.sha256)
dpkg-deb --info dist/genez-explorer_2.2.0_amd64.deb
dpkg-deb --contents dist/genez-explorer_2.2.0_amd64.deb
```

Le paquet local contient les trois exécutables d’une même construction, la bibliothèque MSE privée, les lanceurs, des notices et l’inventaire. Les bibliothèques système et les codecs sont fournis par Ubuntu. Les commandes de test interne doivent rester séparées du répertoire des binaires optimisés.

Tester ensuite le parcours utilisateur sur une installation Ubuntu vierge, notamment les dépendances APT, le lancement depuis le menu, les profils temporaires, la lecture multimédia, l’inspection réseau, la mise à jour et la désinstallation. Le fichier `.sha256` permet de contrôler le transfert. Le script `browser_release.py` vérifie un manifeste signé de schéma 4 pour les trois exécutables, les modules de la fenêtre multimédia, la licence, les notices et l’inventaire. Ce mécanisme reste distinct de la signature du fichier `.deb`.

## Décider de la diffusion

Suivre la [procédure complète](implementation/qualification.md) pour l’inventaire, l’audit récent, les régressions, la revue indépendante et les trois configurations d’endurance. `python3 -B scripts/qualify.py production` expose les pièces manquantes. Un état `BLOCKED` interdit de présenter le candidat comme qualifié. Les résultats des [versions précédentes](validation.md) restent historiques.

Préparer la Release en brouillon. Relier chaque fichier binaire à la révision exacte qui a servi à le construire. Joindre les sources correspondantes, y compris les correctifs, les scripts de construction et les éléments nécessaires à la reconstruction. Documenter les sources des dépendances intégrées. Vérifier ces éléments au regard de la [section 6 de la GPLv3](https://www.gnu.org/licenses/gpl-3.0.html#section6) et des licences des composants concernés. Relire les limites et la procédure de sauvegarde. Pour une diffusion binaire officielle, inclure les textes de licences et notices requis pour la composition réelle, le paquet, les sommes et leur signature vérifiable. Conserver la clé privée hors du dépôt et faire vérifier la signature avec une clé publique authentifiée par un canal indépendant. Si la qualification ou la signature reste en attente, publier uniquement les sources avec ce statut explicite.
