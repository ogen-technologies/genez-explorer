# Rendu des cadres tiers et contrôles anti-robot

Diagnostic du 25 décembre 2026 sur Ubuntu, Genez 1.0.0 en profil Standard et Brave avec Chromium 159. Ce document décrit les constatations et le plan de correction du moteur. La page d’origine signalée n’était pas disponible.

## Ce qui a été reproduit

Les cases [reCAPTCHA v2 de test](https://developers.google.com/recaptcha/docs/faq) et [Turnstile de test](https://developers.cloudflare.com/turnstile/troubleshooting/testing/) sont apparues dans les deux navigateurs. Les essais ont couvert le chargement direct, une zone initialement masquée, le défilement et un dialogue ouvert en différé. Le texte d’avertissement de Google s’est replié sur une largeur anormalement faible dans Genez après réouverture. Aucun défi réel n’a été résolu. Aucun formulaire n’a été soumis.

Avec une politique de page `frame-src 'self'`, les deux navigateurs empêchent l’affichage des cadres tiers. Le document parent a reçu deux événements `securitypolicyviolation` dans Brave et aucun dans Genez. Ce résultat porte sur cette page de test. L’absence d’événement ne suffit donc pas à exclure un refus de la politique du site. [Contraintes CSP de Turnstile](https://developers.cloudflare.com/turnstile/reference/content-security-policy/)

Un second essai isole le moteur avec des pages locales. Le widget fictif s’affiche une fois que son observateur confirme une intersection positive et que sa largeur visible atteint 304 pixels CSS. Ce choix rend le défaut observable sans supposer comment Google ou Cloudflare déclenchent leur affichage.

| Cadre de 304 × 78 pixels | Résultat dans Genez | Résultat dans Brave |
| --- | --- | --- |
| Même origine, visible | Conforme | Conforme |
| Même origine, initialement masqué | Conforme | Conforme |
| Même hôte, autre port, initialement masqué | Affiché, `rootBounds` non nul | Conforme |
| Autre hôte, visible | Widget absent, intersection négative | Conforme |
| Autre hôte, initialement masqué | Widget absent, largeur visuelle restée à 0 | Conforme |
| Autre hôte, largeur initiale de 30 pixels | Widget absent, largeur visuelle restée à 30 | Conforme |

Trois exécutions consécutives du paquet installé ont donné les mêmes résultats. Dans les trois derniers cas, `innerWidth` vaut bien 304, l’observateur signale que la cible visible est hors champ et `rootBounds` contient un objet au lieu de `null`. La présence d’un objet ne démontre pas à elle seule une divulgation de dimensions réelles. Un témoin placé hors champ est resté hors intersection dans les six cas.

## Rejouer le diagnostic

Depuis la racine du dépôt, avec Python 3, Pillow et le paquet installé, lancer le [diagnostic des cadres](../../scripts/diagnose_iframes.py).

```sh
GENEZ_SERVO_RENDERER=software python3 -B scripts/diagnose_iframes.py --binary /usr/bin/genez-inspect
```

Sans `--binary`, le script utilise `target/debug/genez-inspect`. Il vérifie la protection du binaire de production, utilise deux ports temporaires sur la boucle locale et retire sa capture à la fin. Le code de sortie vaut 0 si tous les contrôles passent, 1 si un écart est mesuré, 2 si la capture échoue et 77 si les sockets locales sont interdites.

Pour comparer visuellement, lancer `python3 -B scripts/diagnose_iframes.py --serve`, ouvrir l’adresse indiquée dans les deux navigateurs à 100 % avec une zone de page d’au moins 580 × 540 pixels et attendre deux secondes. Chaque ligne doit afficher cinq indicateurs verts et le mot **Widget**. La colonne **Privacy** vérifie la nullité de `rootBounds` pour les origines différentes. **Clipped** contrôle la cible hors champ. Appuyer sur Entrée pour arrêter les deux serveurs. Ce test local ne charge aucun SDK externe.

## Mise à jour du 26 décembre

Le [test de compatibilité](web-compatibility.md) passe pour le masquage, la réapparition et le retrait d’un cadre de même origine en Standard et Équilibré dans le binaire de développement. Le code synchronise maintenant le viewport visuel dans la boucle propriétaire et masque les dimensions de la racine implicite interorigine. La grille complète à deux hôtes reste à rejouer. Le transfert de la géométrie entre boucles de script reste ouvert.

## Plan de correction initial

### 1. Stabiliser les changements de taille et de visibilité

La [collection de cadres](../../engines/genez-servo/vendor/servo-script/dom/document/iframe_collection.rs) met à jour la taille et le viewport visuel dans la boucle de script locale. Pour un cadre géré par une autre boucle, le message `Resize` arrive dans [ScriptThread](../../engines/genez-servo/vendor/servo-script/event_loop/script_thread.rs). Le chemin de réception met à jour la taille de mise en page sans synchroniser l’objet `VisualViewport` déjà créé.

- Centraliser la synchronisation à la réception de la taille dans la boucle propriétaire du cadre. Réutiliser le traitement de [Window](../../engines/genez-servo/vendor/servo-script/dom/window/window.rs) et regrouper les événements par mise à jour du rendu. Conserver le traitement distinct du zoom de la fenêtre principale.
- Distinguer la taille initiale d’une première mise en page tardive après `display:none`. Vérifier le réveil d’un cadre inactif, le remplacement du document, le retrait du cadre et les notifications en double. [Comportement du viewport dans les cadres](https://developer.mozilla.org/en-US/docs/Web/API/VisualViewport)
- Le [test de retrait du 26 décembre](web-compatibility.md) confirme une panique dans `compute_the_intersection` à la ligne 965 de `intersectionobserver.rs`. Après masquage puis retrait du cadre observé, `padding_box()` peut être absent. Une boîte de mise en page indisponible doit donner une observation non intersectée sans interrompre le document.

### 2. Calculer l’intersection entre boucles de script

Dans [IntersectionObserver](../../engines/genez-servo/vendor/servo-script/dom/intersectionobserver/intersectionobserver.rs), la racine implicite dépend de `top_level_document_if_local()`. Une racine indisponible conduit à un résultat par défaut. Un changement de port suffit à changer l’origine, même lorsque les deux documents partagent leur boucle de script.

- Calculer côté parent la région visible du contenu du cadre en tenant compte du défilement, des transformations, des découpes et des ancêtres imbriqués. Transmettre à la boucle enfant uniquement la région découpée dans les coordonnées locales du cadre, via le routage des pipelines Servo. Ne jamais transmettre de référence DOM interorigine.
- Invalider sur déplacement, défilement, redimensionnement, changement de visibilité et navigation. Ne transmettre que les changements, au plus une fois par mise à jour du rendu et par cadre observé. Écarter les événements d’un ancien document. Ne pas appliquer de visibilité fictive en attendant la première mesure.
- Pour une racine implicite interorigine, renvoyer `rootBounds = null` et ignorer les marges d’observation conformément aux [règles de confidentialité du W3C](https://www.w3.org/TR/intersection-observer/#privacy). Garder le calcul local pour les racines explicites du même document.

### 3. Expliquer une absence sans élargir les droits

Conserver la [politique des profils filtrés](../../engines/genez-servo/src/runtime.rs), les restrictions de la [fenêtre multimédia](../../apps/genez-desktop/webengine/window.py) et la CSP du site. Vérifier la transmission des refus de navigation de sous-cadre au bon document. Une indication dans les outils du site doit distinguer scripts désactivés, cadre refusé par le profil et cadre refusé par le site. Limiter le diagnostic à la catégorie et au document courant. Exclure les URL complètes, cookies, jetons et messages des widgets.

Une absence de case peut être prévue par [reCAPTCHA invisible](https://developers.google.com/recaptcha/docs/invisible) ou les [modes d’affichage de Turnstile](https://developers.cloudflare.com/turnstile/get-started/client-side-rendering/widget-configurations/). Cloudflare indique aussi une [prise en charge limitée des moteurs personnalisés](https://developers.cloudflare.com/cloudflare-challenges/reference/supported-browsers/). Une réussite en démonstration ne garantit donc pas l’acceptation d’une session réelle.

### Critères avant livraison

1. Obtenir six lignes conformes avec le moteur de développement et le paquet de production. Ajouter les variantes de retrait, découpe, réapparition, défilement, zoom, redirection et changement d’onglet à la suite Servo.
2. Vérifier les cibles entièrement masquées, partiellement visibles et hors écran. Confirmer les refus CSP, l’isolation des origines, les cadres sandboxés et la protection des profils filtrés.
3. Contrôler que les pages au repos ne déclenchent aucun sondage périodique ni croissance continue des files de messages. Comparer les coûts de défilement avant et après sur une page contenant plusieurs cadres.
4. Rejouer les démonstrations officielles avec leurs seules clés publiques de test. Si une page réelle reste bloquée, relever le domaine public, l’étape de chargement, le profil et le message affiché, sans conserver d’informations de connexion.
