# Identité visuelle de Genez

Les neuf originaux retenus de la collection `GENEZ-Capitales` sont conservés sans modification. Le [manifeste](manifest.json) indique leurs chemins d’origine, les tailles et les empreintes SHA-256. La compilation et le lancement utilisent uniquement les quatre PNG locaux.

| Élément | Sources fournies | Utilisation |
| --- | --- | --- |
| Symbole | [Noir](symbol-black.svg) · [Blanc](symbol-white.svg) | Identité du lanceur, page, bouton et onglet d’accueil |
| Lettrage GENEZ | [Noir](wordmark-black.svg) · [Blanc](wordmark-white.svg) | Sélection, déverrouillage, diagnostic et page d’accueil |
| Signature horizontale | [Noire](signature-black.svg) · [Blanche](signature-white.svg) | En-tête du projet et référence de placement pour les éditeurs de profil |
| Icône de fenêtre | [Noire](icon-black.png) · [Blanche](icon-white.png) | PNG d’origine en 128 × 128, décodés en RGBA à la demande |
| [Favicon adaptatif](favicon.svg) | SVG avec `prefers-color-scheme` | Documentation et supports Web de Genez |

## Rendu natif

Les deux couleurs de chaque dessin ont les mêmes tracés. Le script de préparation vérifie cette propriété et produit un masque de couverture à un canal pour le [symbole](symbol-mask.png) et un pour le [lettrage](wordmark-mask.png). Les dimensions respectives sont de 384 × 384 et 800 × 192 pixels. Les masques apparaissent en niveaux de gris si on les ouvre directement.

La préparation utilise le SVG autonome du lettrage avec ses marges d’origine. Le sélecteur de profils, le déverrouillage et la page d’accueil centrent le symbole au-dessus du nom. La création et les paramètres de profil réutilisent les deux masques selon les proportions de la signature horizontale.

[`branding.rs`](../../src/branding.rs) choisit le noir ou le blanc selon le contraste avec la surface. Le changement de couleur réutilise la même texture. Le cache conserve jusqu’à quatre tailles physiques par dessin et par instance. L’icône native suit le fond de l’application quand le gestionnaire de fenêtres prend en charge sa mise à jour.

## Maintenance hors ligne

Depuis la racine du projet, la première commande régénère les masques et le manifeste. Elle utilise PyGObject, librsvg et pycairo. La seconde vérifie les ressources et leurs empreintes avec la bibliothèque standard de Python.

```sh
python3 scripts/prepare-brand-assets.py
python3 scripts/verify-design-system.py
```

La régénération utilise seulement les sources de ce répertoire. Les outils de préparation sont facultatifs à la compilation et à l’exécution.
