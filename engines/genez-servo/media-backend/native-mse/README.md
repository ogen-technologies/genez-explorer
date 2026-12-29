# GENEZ native MSE

Petit fork de la bibliothèque **instable** GstMSE de GStreamer **1.28.2**,
chargé dynamiquement par le backend Rust. Il utilise les véritables parseurs,
échantillons, pistes et événements GStreamer. Aucun faux `MediaSource` ni
signal de fin simulé ne remplace le traitement des données.

La bibliothèque amont contient un `gst_source_buffer_remove()` sans suppression
effective. Elle ne suffit donc pas au contrat de GENEZ. Notre fork a un SONAME
séparé, `libgstmse-genez-1.0.so.0`, et exporte
`genez_gst_mse_patch_version() == 1`. Le chargeur Rust exige les deux pour éviter
de confondre cette implémentation avec une bibliothèque système incompatible.

## Construction locale

Depuis la racine du dépôt :

```sh
sh engines/genez-servo/media-backend/native-mse/build-local.sh
sh engines/genez-servo/media-backend/native-mse/build-local.sh --offline --test
python3 engines/genez-servo/media-backend/native-mse/verify-source.py
```

Le script utilise les en-têtes système si `pkg-config` trouve `gstreamer-app-1.0`
en version 1.28 ou supérieure. À défaut, le premier appel télécharge **trois
archives de développement vérifiées par SHA-256**, les extrait uniquement dans `.tooling/mse-build/sysroot` et compile le
C sans Cargo ni installation système. Les URL et empreintes sont dans
`upstream.json` et le script. Le mode `--offline` interdit tout téléchargement et
échoue avec le nom précis de l'archive manquante. Le script principal de build du
navigateur utilise ce mode. La cible provisionnée est Ubuntu Linux **amd64**,
GStreamer **1.28.2**, GLib **2.88.0** ; les bibliothèques d'exécution et plugins
correspondants doivent être présents. Ce provisionnement n'est pas un paquet
universel pour des distributions ou ABI différentes.

L'artefact est installé atomiquement dans
`.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu/`. Le lanceur expose ce dossier via
`LD_LIBRARY_PATH`. Le mode `--test` exige également FFmpeg avec VP8 et Opus ; il
n'installe l'artefact que si les tests réussissent. Les variables
`GENEZ_MSE_BUILD_DIR`, `GENEZ_MSE_DOWNLOAD_DIR` et `GENEZ_MSE_LIBRARY_DIR`
permettent d'isoler construction, cache et destination.

Les fichiers `mse-enumtypes*` sont générés et conservés dans le dépôt : un build
normal n'exige pas `glib-mkenums`. Leur recette est `generate-enums.py`, exécutée
avec GLib **2.88.0** ; l'option `--glib-mkenums CHEMIN` sélectionne l'outil.

## Corrections locales

- Suppression asynchrone réelle des samples sur l'intervalle de présentation,
  jusqu'au prochain point d'accès aléatoire, avec retrait des dépendances de
  décodage, stockage et plages `buffered` mis à jour.
- Fin d'append établie par le marqueur du parseur après consommation des samples,
  et attente du propriétaire par condition. Une absence de données ne génère
  plus de faux `update`/`updateend` périodiques.
- Abort remet effectivement le parseur à zéro, hors mutex de son propriétaire.
  L'état public devient immédiatement inactif ; `abort` puis `updateend` sont
  réservés avant toute nouvelle admission. Le reset asynchrone conserve les
  octets, le statut et les propriétés d'un append/remove admis immédiatement
  après abort. Un abort inactif ne fabrique pas ces événements. EOS reste une
  opération distincte de drainage.
- Reprise après abort : anciens appsinks retirés, pistes identifiées par ID
  stable, fin de piste réinitialisée et identités exposées au décodeur conservées.
- Erreur du parseur traitée sur la tâche propriétaire pour éviter qu'une tâche
  se joigne elle-même. Les callbacks arrivant pendant abort/erreur sont ignorés.
- `timestampOffset` signé appliqué aux PTS/DTS des samples en mode `segments`,
  sans modifier les buffers partagés du parseur. Les temps négatifs/overflow et
  frames hors fenêtre sont rejetés jusqu'au prochain point d'accès décodable.
  L'ABI publique reste `GstClockTime` ; ses bits représentent ici un
  `GstClockTimeDiff` signé pour cette propriété seulement.
- Validation correcte d'`appendWindowStart` : le début doit précéder la fin,
  y compris lorsque cette fin est infinie.
- Couverture d'une plage dans un seul GOP reconnue, y compris après seek, et
  trous entre GOP refusés. Les seuils de disponibilité sont bornés par la durée,
  sans forcer artificiellement un état prêt.
- Disponibilité évaluée sur l'horloge de présentation du parent pipeline, et non
  sur les timestamps des samples déjà poussés vers le décodeur. Cela évite une
  fausse famine de données lorsque les files de décodage ont de l'avance,
  notamment après seek et juste avant EOS. Sans parent/query valide, le calcul
  conserve son repli source pour les usages natifs sans pipeline.
- Mutex de découverte des pistes libéré même si un second init est encore
  absent ; les buffers inactifs sont exclus de la liste active.
- L'observation du lien utilise le signal `linked`, pour laisser le sink
  `decodebin3` enregistrer son entrée. Les flux déjà parsés transmettent leur
  collection juste après `STREAM_START`, avant caps et segment.
- Chaque sample sorti de la file est libéré après envoi, y compris en erreur.
- `genez_gst_media_source_reopen()` rouvre réellement `ended`, refuse `closed`
  et ne soumet pas de données factices pour changer l'état.

Chaque append est limité à **16 MiB**. Les octets accumulés sans aucun sample
analysé sont limités à **32 MiB**, puis ce compteur repart à zéro à réception d'un
sample. Cela évite une limite cumulative qui casserait les longues vidéos. Le
quota de stockage codé et les limites de sources, buffers et files du backend
Rust s'ajoutent à ces bornes. Ces bornes ne prétendent pas mesurer toute
allocation interne possible d'un codec ou remplacer l'isolation du processus.

## Vérification et portée

`test-remove.c` vérifie six cas : suppression partielle d'un GOP, dépendances
PTS/DTS réordonnées, cycle public remove/abort, plages de VP8 réellement parsé
avec EOS/remove/abort/reappend et offsets ±0,5 s, deux buffers VP8/Opus
alimentés en fragments de 701 octets, puis un abort suivi d'un append immédiat
alors que l'ancienne fin reste bloquée dans la file. Ce dernier cas vérifie
l'ordre de deux fins distinctes ainsi que les plages réelles et la conservation
des propriétés définies après abort. Le cas VP8 couvre aussi une plage entièrement
contenue dans un GOP.

`../../tests/mse_pipeline_smoke.py` complète ces régressions avec deux entrées
`decodebin3`, pixels vidéo changeants, PCM non nul, horloge partagée et nettoyage.
Le scénario de régression étendu vérifie aussi pause, seek vers 3 s et reprise
jusqu'à l'EOS réel, sans baisse de disponibilité prématurée.
Il vérifie le décodage audio ; son `fakesink` ne prouve pas le son physique des
haut-parleurs. Les tests DOM de GENEZ couvrent le raccord avec le navigateur.

Cette base ne revendique pas une conformité MSE complète. Le chemin `sequence`
amont, en particulier ses offsets négatifs et changements de piste, n'est pas
validé par ces tests ; les flux adaptatifs testés utilisent `segments`.
`changeType`, EME/DRM, tous les codecs, toutes les variantes de conteneur et une
compatibilité YouTube en ligne ne sont pas établis par les fixtures locales.
L'accès au site réel peut également être bloqué par le réseau du banc de test.

## Sources et licence

Les 29 fichiers amont viennent du tag officiel `1.28.2`, sous
`subprojects/gst-plugins-bad/gst-libs/gst/mse/`. `upstream.json` donne les URL,
SHA-256 amont, SHA-256 locaux et fichiers générés. `genez.patch` contient les
modifications apportées aux originaux ; `verify-source.py` inverse ce patch,
vérifie les 29 empreintes amont, puis le réapplique et compare les résultats.
Les fichiers locaux supplémentaires sont identifiés séparément.

Les notices originales sont conservées. Les sources autorisent la LGPL 2.1 ou
ultérieure selon leurs notices ; le texte officiel est dans `COPYING.LIB`.
Le C modifié, son patch et sa recette de construction doivent rester disponibles
lors d'une distribution de cette bibliothèque. Cette bibliothèque dynamique
reste remplaçable séparément du binaire Rust.
