# Gen Cypher 7.0.0 pour Genez

Genez embarque les modules Rust du chiffrement symétrique et du format de fichiers authentifiés XGF3. Le paquet source est `@ogen-technologies/gen-cypher`, par 0G3NS3C, sous licence ISC. La révision importée est `91871e389341fe66bdb50daefc964036829c3097` (arbre Git `rust/` de référence `ac764ff5a60ade3d295d819e53704004aee50bb3`).

| Paramètre | Valeur |
| --- | --- |
| Version Cargo | `7.0.0` |
| Versions symétrique et fichier | `3` |
| Suite courante | `0x0309` |
| Préfixe de fichier | `58 47 46 33 03 03 03 09` |
| Taille de bloc utilisée par Genez | 2 Kio |

## Périmètre de l’import

- Les algorithmes et le code de production de chaque module de `src/` proviennent de `rust/src/`. Le point d’entrée `lib.rs` ne publie que les API nécessaires. Les chemins des vecteurs de tests pointent vers `tests/vectors/`, alimenté depuis `__test__/fixtures/` du paquet source.
- Les adaptations locales utilisent les tranches Rust de taille fixe et la méthode is_multiple_of pour les contrôles de longueur. Seules les tailles sont affichées en cas d’échec des assertions sur les masques. La compatibilité est contrôlée par les vecteurs du fournisseur.
- Le manifeste conserve les versions des dépendances natives utilisées et fixe Rust 1.88 comme dans Genez. Le verrou du navigateur se trouve à la racine du dépôt. Le verrou de ce dossier sert aux tests autonomes du fournisseur.
- Le navigateur utilise uniquement `FileCipher::encode_v3` et `FileCipher::decode_v3` avec la suite courante. Android, WASM, la CLI, le coffre de provisionnement et les API post-quantiques ne font pas partie de cette intégration.
- Le paquet isolé [genez-xgen-v3-reader](migration/src/lib.rs) conserve le décodeur de l’ancien arbre Git `69691f60da6786fcb2a1457f5df68cdd27461056` de Genez. Il expose uniquement la lecture authentifiée de la suite `0x0301` avec le contexte historique du navigateur. Les profils encore verrouillés et les anciennes sauvegardes nécessitent ce lecteur.

## Vérification ciblée

Depuis la racine de Genez, ces commandes vérifient les vecteurs partagés avec JavaScript, le format de fichier et la migration du navigateur.

```sh
sh scripts/dev-local.sh test --manifest-path gen-cypher/Cargo.toml --release --offline --locked --lib -p gen-cypher -- frozen_v3_vectors_match_javascript suite_0309_rejects_previous_suite_messages xgf3_roundtrip_including_empty_input
sh scripts/dev-local.sh test --offline --locked -p genez-infrastructure --lib -- migration_tests:: xgen::tests
```

Le [guide du stockage local](../docs/implementation/xgen-local-storage.md) décrit les données migrées et les conditions de reprise après interruption.
