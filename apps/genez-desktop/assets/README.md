# Assets locaux de l’interface

## Logo actif

Le [dossier de marque](brand/README.md) contient le symbole, le lettrage GENEZ et la signature en noir et en blanc, les icônes de fenêtre et le favicon adaptatif. Le [manifeste](brand/manifest.json) relie les originaux aux fichiers utilisés par le navigateur.

[`branding.rs`](../src/branding.rs) embarque deux masques à un canal et deux icônes PNG, soit **20 488 octets**. Les textures du symbole et du lettrage sont partagées entre les couleurs. L’interface choisit celle qui offre le meilleur contraste avec le fond. Le navigateur fonctionne hors ligne sans lecteur SVG pour ces ressources.

## Design system autonome

[`design-system/`](design-system/) contient les actifs utiles transférés depuis le kit UIX fourni pour ce projet. Leur provenance et leurs empreintes figurent dans [`provenance.json`](design-system/provenance.json). La compilation et l’exécution de Genez n’utilisent ni le dossier temporaire `uix`, ni sa galerie, sa vidéo, Vue ou SCSS. Les tokens et primitives adaptés à egui appartiennent à [`theme.rs`](../src/theme.rs) et [`widgets.rs`](../src/widgets.rs) ; ils ne stylisent pas les pages Web.

Les ressources conservées sont :

- `fonts/source/` : quatre sources variables WOFF2 locales, DM Sans et Manrope, avec sous-ensembles latin et latin étendu.
- `fonts/*.ttf` : six instances statiques compatibles egui, DM Sans 400/600 et Manrope 600 pour chaque sous-ensemble. Elles sont embarquées directement ; aucune conversion n’a lieu pendant la compilation ou le lancement.
- [`fonts/manifest.json`](design-system/fonts/manifest.json) : relation entre chaque source, poids, fichier TTF et somme SHA-256.
- `icons/` : sous-ensemble des SVG Lucide de référence. Les contrôles Rust dessinent leurs équivalents vectoriels et gardent le même vocabulaire d’actions ; aucun SVG provenant d’un utilisateur n’est chargé pour ces commandes.
- [`reference/tokens.json`](design-system/reference/tokens.json) : inventaire de référence avec ses sélecteurs et expressions contextuelles. Les valeurs réellement appliquées sont les tokens Rust du thème ; ce fichier ne constitue pas une feuille de style importée au lancement.

DM Sans et Manrope sont distribuées sous **SIL Open Font License 1.1** ; les notices originales restent dans [`fonts/dm-sans-LICENSE`](design-system/fonts/dm-sans-LICENSE) et [`fonts/manrope-LICENSE`](design-system/fonts/manrope-LICENSE). Les SVG Lucide conservent leur [licence ISC](design-system/icons/LICENSE). Ces notices accompagnent les actifs embarqués et leurs redistributions ; elles ne changent pas la provenance du logo Genez fourni par l’utilisateur.

Depuis la racine du projet, la vérification est une lecture locale, sans compilation ni accès réseau :

```sh
python3 scripts/verify-design-system.py
```

Elle vérifie les empreintes des sources et des TTF, les licences attendues, les actifs conservés et les chemins des `include_bytes!` / `include_str!`. Elle contrôle également l’absence de dépendance des sources desktop au dossier temporaire `uix`. Elle ne remplace pas les tests d’interaction, de contraste ou de rendu.

La régénération des six TTF est une opération de maintenance facultative :

```sh
python3 scripts/prepare-design-fonts.py
```

Cette commande requiert **fontTools et Brotli** dans l’environnement Python de maintenance. Elle lit uniquement `fonts/source/`, instancie les poids, conserve les horodatages sources et réécrit les TTF ainsi que leur manifeste. Ces outils ne sont pas des dépendances de l’application. Après une modification intentionnelle des sources ou du générateur, examiner les fichiers produits et actualiser les empreintes correspondantes de `provenance.json` avant de relancer la vérification ; ne pas remplacer les notices de licence.
