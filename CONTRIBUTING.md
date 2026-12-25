# Contribuer à genez-explorer

Les tickets et propositions en français ou en anglais sont bienvenus. Pour une faille potentielle, suivez [SECURITY.md](SECURITY.md). Pour un bug fonctionnel, indiquez la version, la plateforme, les étapes, le résultat attendu et le résultat observé. Utilisez des données fictives.

## S’orienter

| Dossier | Responsabilité |
| --- | --- |
| [apps](apps/) | Bureau egui et inspecteur en ligne de commande |
| [crates/genez-domain](crates/genez-domain/) | Politiques et types métier |
| [crates/genez-application](crates/genez-application/) | Onglets, profils, navigation et interfaces des moteurs |
| [crates/genez-infrastructure](crates/genez-infrastructure/) | Réseau, stockage, lancement des processus et événements |
| [crates](crates/) | Confinement, contrats, GPU et moteur interne pour les tests |
| [engines/genez-servo](engines/genez-servo/) | Espace Cargo séparé pour le rendu Web et les médias |
| [gen-cypher](gen-cypher/) | Import amont et lecture des anciens profils |
| [packaging/linux](packaging/linux/) | Métadonnées Ubuntu et lanceur de bureau |

Lisez l’[architecture](docs/architecture.md) avant de déplacer une responsabilité entre couches. Maintenez les règles d’accès dans les processus qui les appliquent. Pour un changement temps réel, testez la saturation, les réponses tardives après fermeture et le parcours nominal. Réservez les mesures de rendu au profil optimisé et indiquez le matériel et le protocole de mesure.

## Développer et tester

Suivez les [prérequis Ubuntu](docs/guide.md#installer-les-prérequis). Les tests Python utilisent aussi `python3-pil`, `openssl` et `desktop-file-utils`. La création et la vérification des icônes utilisent le décodeur `librsvg` de FFmpeg fourni par Ubuntu. La suite ordinaire ne construit pas le moteur Servo complet. Utilisez un répertoire de développement séparé pour préserver les exécutables optimisés.

```sh
export CARGO_TARGET_DIR="$PWD/.tooling/qualification-tests/host"
python3 -B -m unittest discover -s scripts
python3 -B scripts/verify-design-system.py
cargo fmt --all --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --all-targets --locked --features production -- -D warnings
cargo test --locked --manifest-path engines/genez-servo/Cargo.toml --no-default-features
cargo test --locked --manifest-path gen-cypher/Cargo.toml --workspace
cargo run --locked -p genez-desktop -- --internal --smoke-test
unset CARGO_TARGET_DIR
```

Les scripts `sh scripts/dev-local.sh` acceptent les arguments de Cargo et détectent un cache local préexistant. Les tests de sockets Unix nécessitent un environnement Linux qui les autorise. Le [parcours natif](docs/implementation/qualification.md) utilise des répertoires isolés. `sh scripts/clean-local.sh --tests-only` retire les caches de test identifiés par Cargo après les tests.

## Licence des contributions

Les contributions au code original suivent la [GNU GPL version 3 uniquement](LICENSE) (`GPL-3.0-only`). Pour un apport externe, indiquez sa provenance, sa version, sa licence et les modifications réalisées dans [THIRD_PARTY.md](THIRD_PARTY.md). Conservez les notices des projets intégrés, y compris dans les correctifs.

## Proposer une modification

- Décrivez le problème, la correction, les vérifications et les limites restantes. Ajoutez un test de régression pour un défaut corrigé.
- Gardez les versions et verrous Cargo cohérents. Les correctifs [Servo](engines/genez-servo/vendor/README.md) et [hôte](vendor/upstream.json) doivent pouvoir être reconstruits avec `vendor_patch.py`. Conservez les notices amont.
- Vérifiez `git diff --check` et `python3 -B scripts/check_public.py`. Relisez aussi les changements indexés et les images. Les contrôles automatiques ne détectent pas toutes les données personnelles.
- Mettez à jour les deux présentations et les guides si le parcours utilisateur change. Respectez les [licences des composants](THIRD_PARTY.md).

## English

The original browser code and contributions to it use [GPL-3.0-only](LICENSE). Preserve the license and provenance of any third-party code or assets. Use the [English setup guide](docs/guide.en.md), then run the checks above in a separate Cargo target directory. Keep changes focused, add a regression test, document remaining limitations and preserve dependency licenses. Use synthetic data for issues and screenshots. Follow the [security policy](SECURITY.md) for private reports.
