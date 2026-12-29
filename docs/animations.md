# Animations et clics natifs

Le test [`animations_bench.py`](../engines/genez-servo/tests/animations_bench.py)
exécute la vraie page [`animations.html`](../engines/genez-servo/tests/fixtures/animations.html)
dans Servo et observe ses pixels RGBA pendant six secondes par scénario.
Les compteurs JavaScript servent au diagnostic ; ils ne suffisent pas à prouver
qu'une animation est affichée.

```sh
GENEZ_AUDIO_SINK=fakesink \
LD_LIBRARY_PATH=.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu \
python3 -B engines/genez-servo/tests/animations_bench.py \
  .tooling/servo-target/debug/genez-servo \
  --seconds 6 --capture-mode both --mode all --renderer software \
  --output /tmp/genez-animations.json --assert-live
```

Ajouter `--build-profile browser` seulement lorsque ce profil a été vérifié.
`fakesink` est ici un choix de test explicite ; ces mesures graphiques ne
vérifient aucune sortie sonore physique.
Un résultat avec des échecs est enregistré même avec `--assert-live` ; cette
option fait aussi retourner un code d'échec au processus de test. La validation
porte sur les fonctions natives disponibles. Les API absentes sont conservées
dans `unsupported_features` et leurs clics ne sont pas déclarés réussis.
Une API annoncée dans `Ready` mais inutilisable, ou un `Element.animate()`
partiellement exposé qui interrompt l'initialisation du site, fait échouer le test.

Après la correction des métriques de champs Web, les six scénarios ont aussi
été exécutés pendant deux secondes chacun avec le transport différentiel :
aucun échec et 72 clics natifs confirmés, y compris après redimensionnement
et navigation. Le [rapport](validation/text-controls/animations.json) conserve
les mesures et l'absence de Web Animations. Ce contrôle en llvmpipe vérifie
une non-régression ; il n'établit pas un gain de vitesse ou une cadence physique.

## Protocole

Chaque scénario utilise une nouvelle page de 960 × 768 pixels, sans réseau :
HTML, CSS, JavaScript et document de navigation suivant sont fournis au moteur.
`--width` et `--height` permettent aussi les mesures 1080p et 4K ; la scène et ses
régions observées restent identiques. `--transport delta` utilise le protocole
différentiel négocié par le desktop, reconstruit les pixels exacts puis applique
les mêmes observations. `--transport raw`, par défaut dans ce banc, conserve
la comparaison avec les exécutables anciens. Le temps de capture différentiel
inclut ici la reconstruction Python : ce client n'est pas le desktop Rust.
Après chargement et première peinture effective, le test attend 750 ms puis
observe séparément les régions DOM/rAF, CSS transform, Canvas2D, WebGL et Web
Animations API. Il mesure leurs changements de pixels, les positions des blocs,
les intervalles entre changements et les interruptions supérieures à 250 ms.

Le mode `events` demande une image uniquement après une notification `Frame`,
comme l'application. Le mode `poll` force des captures à 60 Hz : il permet de
déceler un cas où une capture forcée réveille le rendu et masque une notification
manquante. Les scénarios `css` et `raf` isolent leurs sources d'animation ;
`combined` les active ensemble. La cadence mesure les pixels reçus par le client
du moteur, et non le rafraîchissement physique d'un écran.

Le test clique douze fois sur les boutons déplacés par rAF et CSS, et par WAAPI
si son initialisation native atteint l'enregistrement du gestionnaire, avec
les coordonnées tirées de l'image réellement peinte et des événements natifs
`pointer down/up`. Il vérifie aussi six clics après redimensionnement puis six
après navigation vers un nouveau document. Il n'utilise pas `element.click()`.
L'accusé de réception d'une commande indique son admission ; le compteur DOM
dispose d'un délai borné pour attendre son exécution. Un éventuel réveil par
redimensionnement ou rAF est consigné séparément, sans transformer un échec
normal en réussite.

L'initialisation du bouton WAAPI appelle `Element.animate()` et
`document.getAnimations()` avant d'enregistrer son gestionnaire. Elle reproduit
ainsi le cas d'un script de site qui s'arrête sur une API absente et laisse ses
boutons sans gestionnaire. Les API manquantes sont explicites dans le rapport.

## Mesure initiale

[`animations-before.json`](validation/animations-before.json) identifie le
binaire mesuré par SHA-256 `3aa2d14c8ff45aed55b0c71df203f49409d8b09bf4fa92c0d41ba039662c675f`,
156 707 312 octets, modifié le 17 octobre 2026 à 20:52:33 UTC. Son profil de
compilation est inconnu. Il diffère du binaire `20cc1bd5…` utilisé pour les
anciens benchmarks statiques : leurs performances ne se comparent pas directement.
Le moteur testé annonce `llvmpipe (LLVM 21.1.8, 256 bits)`, en rendu logiciel.

Cadence des changements de pixels en mode `events`, chaque ligne sur six secondes :

| Scénario | DOM/rAF | CSS transform | Canvas2D |
| --- | ---: | ---: | ---: |
| Ensemble | 59,618/s | 59,784/s | 59,618/s |
| CSS seul | désactivé | 60,116/s | désactivé |
| rAF seul | 59,786/s | désactivé | 59,786/s |

Le mode `poll` donne entre 59,614 et 60,118 changements par seconde pour les
régions actives. Aucune animation disponible ne présente de gel supérieur à
250 ms ; le plus grand intervalle observé est de 45,713 ms. Aucun recul de
`performance.now()` ou des timestamps rAF n'est observé. Ce petit scénario local
ne reproduit donc pas un gel général de ces mécanismes, et ne prouve pas leur
compatibilité avec tous les sites.

Canvas2D fonctionne. Les contextes WebGL sont absents. `Element.animate()` et
`document.getAnimations()` sont absents : le script WAAPI rencontre
`TypeError: waapiButton.animate is not a function`, son gestionnaire n'est pas
enregistré et ses douze clics produisent zéro activation. Le rapport initial
contient explicitement ces échecs ; il ne constitue pas une validation globale.

Dans les deux modes de capture, les boutons rAF et CSS reçoivent chacun leurs
12 clics, puis le bouton fixe reçoit 6/6 après redimensionnement et le nouveau
document 6/6 après navigation. Après navigation, la lecture immédiate donne zéro,
puis les six activations sont visibles environ 4,2 ms plus tard, sans réveil par
redimensionnement ou rAF. Une lecture immédiate aurait signalé à tort des clics
perdus.

Le rapport contient aussi `timeOrigin`, `performanceNow` et `dateNow` provenant
d'une même évaluation JavaScript. Leur relation donne environ
`timeOrigin + performanceNow - dateNow = -1 792 127 923 013 ms`.
L'origine exposée ressemble ici à une origine monotone brute plutôt qu'à une
date relative à l'époque Unix. La référence W3C rattache `timeOrigin` à l'époque
Unix tout en conservant une horloge monotone pour les durées ; cela justifie
une correction distincte, sans démontrer qu'elle cause les gels signalés.
[W3C High Resolution Time Level 2, origine temporelle](https://www.w3.org/TR/2019/REC-hr-time-2-20191121/#dom-performance-timeorigin).

La régression ajoute une vérification de stabilité de `timeOrigin` pendant le
scénario et exige un écart inférieur à 100 ms entre `timeOrigin + now` et
`Date.now()`. Ces valeurs sont lues dans le même appel JS, sans inclure la
latence du protocole. Le rapport initial conserve les valeurs brutes mesurées
avant l'ajout de cette assertion.

## Diagnostic de l'API expérimentale

Le candidat de validation
[`animations-experimental-waapi-rejected.json`](validation/animations-experimental-waapi-rejected.json)
a activé la préférence Web Animations native pour vérifier son comportement
réel. `Element.animate()` renvoie alors un objet, mais `document.getAnimations()`
reste absent, `Animation.currentTime` n'est pas exposé et les pixels WAAPI ne
bougent pas. Le script du bouton s'interrompt et reçoit zéro activation sur
douze clics. Ce candidat est rejeté ; il ne constitue pas un navigateur validé.

Ce défaut est confirmé dans les sources locales de Servo 0.7 :
[`Element::Animate`](../engines/genez-servo/vendor/servo-script/dom/element/element.rs)
laisse la mise en lecture à l'étape `TODO: Step 6`,
[`Animation`](../engines/genez-servo/vendor/servo-script/dom/animations/animation.rs)
ne contient que les associations d'effet et de timeline, et
[`KeyframeEffect::Constructor`](../engines/genez-servo/vendor/servo-script/dom/animations/keyframeeffect.rs)
ne traite pas encore les options de durée. Les bindings WebIDL commentent
`currentTime`, les commandes de lecture et `getAnimations()`.

Le gestionnaire d'animations CSS utilise les états Stylo produits par le calcul
des styles. Il n'existe pas de chemin déjà implémenté pour y jouer un
`KeyframeEffect` DOM. Une préférence ne complète donc pas WAAPI. L'exposition
expérimentale est désactivée pour préserver la détection de fonctionnalités des
sites, et la capacité annoncée reste fausse. Aucun substitut JavaScript n'est
injecté. Les sites exigeant WAAPI ou WebGL restent une limite de compatibilité.

Le rapport initial exigeait WAAPI et enregistrait donc ces absences comme des
échecs. Le rapport final distingue explicitement le cœur disponible des API
non prises en charge : un résultat du cœur réussi ne signifie pas que WAAPI a
été implémentée, ni que les sites qui l'exigent sont devenus compatibles.

## Mesure après corrections

[`animations-after.json`](validation/animations-after.json) mesure le binaire
installé, compilé avec le profil `browser` puis débarrassé des symboles de debug :
SHA-256 `f19309001b2d5b81e846ce61bf3d37b7bb8ccaf8f724f9ac31aa7cac7e204f39`,
118 666 848 octets. Les compilations et les autres tests étaient terminés avant
la mesure. La fixture reste identique à celle du rapport initial.

Cadence des changements de pixels en mode `events`, six secondes par scénario :

| Scénario | DOM/rAF | CSS transform | Canvas2D |
| --- | ---: | ---: | ---: |
| Ensemble | 59,616/s | 60,115/s | 59,616/s |
| CSS seul | désactivé | 59,990/s | désactivé |
| rAF seul | 60,117/s | désactivé | 60,117/s |

Le mode `poll` donne entre 60,111 et 60,118 changements par seconde pour les
régions actives. Les six scénarios valident le cœur disponible, sans gel de
pixels supérieur à 250 ms ; le plus grand intervalle est de 33,426 ms.
Les notifications de changement suffisent donc à maintenir les animations de
cette fixture, sans exiger des captures forcées pour les réveiller.

Les clics natifs réussissent tous : 24/24 sur les boutons rAF, 24/24 sur les
boutons CSS, 12/12 après redimensionnement et 12/12 après navigation, soit
72/72 au total. Le rapport conserve les compteurs immédiats et les attentes
bornées de traitement DOM. Les clics WAAPI sont marqués non pris en charge,
avec `actual: null` et `passed: null`, sans les compter comme des succès.

`performance.timeOrigin` reste stable dans chaque document. Les horloges
`performance.now()` et rAF ne reculent pas ; l'écart maximal entre
`timeOrigin + now` et `Date.now()` est de 0,93 ms dans les douze relevés.
La correction de l'origine temporelle est donc vérifiée, contrairement à
l'origine monotone brute exposée dans la mesure initiale.

`unsupported_features` contient explicitement `web_animations` et `webgl`.
Ces mesures utilisent `llvmpipe (LLVM 21.1.8, 256 bits)` en rendu logiciel et
une cible de capture de 60 Hz ; elles ne valident pas le GPU physique ni une
cadence d'écran de 120 ou 144 Hz. Le scénario initial approchait déjà 60 Hz :
ces résultats démontrent la stabilité du cœur testé et la correction de son
horloge, sans établir une avance sur les autres navigateurs ou la compatibilité
des sites exigeant les API encore absentes.
