# Lecture audio et vidéo native

Le moteur était compilé avec `servo-media-dummy` comme backend actif. L'existence
de `AudioContext` et `<audio>` dans le DOM ne permettait donc pas de jouer du son.
Le worker Linux utilise maintenant le backend Rust local
[`genez-media-gstreamer`](../engines/genez-servo/media-backend/src/lib.rs), activé par
la feature Servo `media-native-gstreamer`.

Ce backend charge les bibliothèques GStreamer 1.x installées avec `libloading`.
Il n'a besoin d'aucun interpréteur Python à l'exécution ni des headers GStreamer
pour être compilé. Les bibliothèques et plugins GStreamer restent des prérequis
système. Les fonctions C, leurs références et les rappels sont isolés dans
[`ffi.rs`](../engines/genez-servo/media-backend/src/ffi.rs) ; les modules de lecture,
source, décodage et sink interdisent `unsafe`.

## Fonctionnement

- **Web Audio** : le graphe Servo produit le PCM, puis `appsrc` envoie du F32LE
  stéréo à `rawaudioparse`, `audioconvert`, `audioresample` et à la sortie audio.
  Les horodatages sont calculés à partir du nombre de samples. Un budget commun
  à la file Rust et à `appsrc`, arrondi aux quanta de 128 samples, borne ce PCM à
  environ 40 ms. Les buffers déjà consommés par `appsrc` libèrent ce budget et
  réveillent le thread de rendu ; cette borne ne mesure pas la latence ajoutée
  par le pilote et le périphérique.
- **`decodeAudioData`** : `decodebin` et `appsink` décodent réellement les octets,
  rééchantillonnent au sample rate demandé et transmettent les plans PCM au
  graphe. L'entrée reste limitée à 128 Mio, le PCM décodé à 64 Mio et le travail
  à 20 secondes. Un format invalide déclenche le callback d'erreur.
- **HTML audio/vidéo** : seul Fetch Servo récupère les ressources. GStreamer
  reçoit les octets via `appsrc` et n'ouvre jamais l'URL distante. La source
  utilise un fichier anonyme Linux `memfd`, limité à 128 Mio par ressource et
  à 256 Mio de données encodées par processus pour ces sources. Une ressource
  entièrement reçue reste navigable dans ce spool même sans réponse HTTP Range.
  En fin de lecture, la position terminale reste égale à la durée ; les relevés
  tardifs de l'horloge native ne la font pas reculer. Aucun fichier média nommé
  n'est conservé après un crash ou une terminaison forcée du worker.
- **Vidéo** : `decodebin` choisit les décodeurs disponibles. Les images sont
  converties en BGRA, format demandé par Servo, puis remises au rendu natif.
  La queue appsink conserve au maximum deux images et abandonne les anciennes.
- **Cycle de vie** : fermer un lecteur annule la source affamée ; son worker
  propriétaire remet le pipeline à `NULL`. Le canal de cycle de vie acquitte
  la destruction des AudioContext. Après
  `AudioContext.close()`, `currentTime` reste lisible et figé pendant que la
  promesse de fermeture se résout.

Le lecteur attend les caractéristiques de chaque piste reliée par `decodebin` avant d’annoncer la liste initiale. Un flux audio seul peut démarrer sans image. Sur un fichier contenant les deux pistes, le lecteur attend aussi les dimensions de la vidéo. La durée d’un WebM peut évoluer pendant le décodage. La position de fin suit la dernière durée annoncée.

Le lecteur HTML possède un worker dédié. La création du pipeline, son ouverture
audio, les changements d'état, seek/vitesse, requêtes d'horloge et destruction
GStreamer restent exclusivement sur ce worker. Le thread JavaScript admet les
commandes dans une file non bloquante de 16 entrées et lit un état Rust en cache ;
une file saturée retourne une erreur explicite. Volume, mute et taille d'entrée
restent consultables/modifiables pendant l'ouverture du périphérique. Chaque
tour traite au plus 16 commandes avant la vidéo, les erreurs et EOS, et au plus
32 lecteurs natifs peuvent rester actifs par processus.

Fermer un lecteur annule sa source et notifie le worker sans appel C ni attente
de thread côté Script. Les objets GStreamer n'appartiennent jamais à l'état
partagé avec Script. Une ouverture système bloquée peut donc immobiliser son
worker média ; elle ne doit pas immobiliser la page ou la fermeture du processus.
`SeekDone` attend un nouveau preroll après le seek avec purge, pour chaque flux
audio/vidéo négocié. La notification d'état qui suit permet au DOM de reprendre
la lecture lorsque les données futures sont réellement disponibles. Le scénario
audio exerce aussi la reprise immédiate depuis `onended`, avec résolution de
la nouvelle promesse et progression de l'horloge après retour au début.

La destination Web Audio possède également son propre worker. Le pipeline et
tous les appels C, y compris l'ouverture, les transitions et la destruction,
restent sur ce worker. Le thread de rendu échange uniquement du PCM borné, un
état Rust et un signal de réveil coalescé dans une case. Le worker traite au
plus 16 blocs par tour ; le processus admet au plus 32 sorties Web Audio.
L'admission de `play`/`resume` ne certifie pas l'ouverture physique : elle permet
au graphe de tourner sans attendre un serveur audio. Une erreur native reste
visible dans les diagnostics et les appels suivants. Une ouverture système
bloquée peut retenir un worker, sans appel C ni attente de destruction sur le
thread de rendu ou Script. Seule la factory observée dans un statut de sortie
atteste une ouverture ; elle ne prouve pas l'audibilité.

`ready.audio_backend` annonce `gstreamer-native` lorsque les bibliothèques,
symboles et plugins obligatoires sont trouvés ; sinon `unavailable`. Cet état
ne promet pas qu'une sortie physique est ouverte. L'ouverture est effectuée
par les workers média lors du chargement ou du démarrage du graphe ; seule
la négociation de la sortie permet de la confirmer.

## Ubuntu et choix de sortie

Le chargement utilise les sonames `libgstreamer-1.0.so.0`,
`libgstapp-1.0.so.0`, `libgobject-2.0.so.0` et `libglib-2.0.so.0`. Les factories
`appsrc`, `appsink`, `decodebin`, `audioconvert`, `audioresample`,
`rawaudioparse` et la sortie choisie doivent être installées. Chaque format média
demande aussi son démultiplexeur et son décodeur. Les bibliothèques système et
plusieurs plugins de lecture étaient déjà présents sur la machine Ubuntu de
développement ; la compilation du projet ne les installe pas.

Les outils système permettent de diagnostiquer leur présence :

```sh
gst-inspect-1.0 --version
gst-inspect-1.0 appsrc
gst-inspect-1.0 decodebin
gst-inspect-1.0 autoaudiosink
gst-inspect-1.0 pulsesink
```

Une bibliothèque ou factory absente produit une erreur réelle. Un backend
disponible au démarrage peut encore rencontrer un codec ou un périphérique
indisponible au lancement de la lecture.

En production, le moteur convertit le son en PCM S16LE stéréo à 48 kHz et écrit
dans un tube via `fdsink`. Le navigateur lance `/usr/bin/pw-cat` ou
`/usr/bin/pacat` selon la session. Ces outils doivent être présents sur la
machine. Fermer la page arrête ses sorties. Le mode de test `fakesink` est
ignoré en production. La validation physique reste à effectuer selon le
[guide de qualification](implementation/qualification.md).

### Moteur autonome de développement

La sortie par défaut du moteur autonome est `autoaudiosink`. Pour sélectionner explicitement le
serveur PulseAudio, y compris la compatibilité PulseAudio de PipeWire :

```sh
GENEZ_AUDIO_SINK=pulsesink ./target/debug/genez
```

`GENEZ_AUDIO_SINK` n'accepte que `autoaudiosink`, `pulsesink`, `pipewiresink`,
`alsasink` et `fakesink`. Les chaînes de pipeline arbitraires sont refusées.
`fakesink` est une sélection explicite réservée aux tests sans sortie audible ;
il n'est jamais choisi par l'adaptateur comme backend de remplacement.
GStreamer `autoaudiosink` suit sa propre détection et peut avertir qu'aucun
périphérique n'est disponible. L'adaptateur vérifie maintenant la factory de
sortie réellement sélectionnée après négociation. Si `autoaudiosink` choisit
une sortie de test muette, la lecture échoue explicitement au lieu de continuer
avec une horloge silencieuse. Un `fakesink` reste accepté uniquement lorsqu'il
est choisi explicitement par `GENEZ_AUDIO_SINK=fakesink`. Sélectionner
`pulsesink` rend aussi un problème de connexion au serveur audio explicite.

Le backend expose `take_diagnostics()` : une file bornée à 64 statuts contient
la factory de sortie ouverte et des codes d'avertissement/erreur. Les détails
de supervision sont fixes et ne contiennent aucune URL ou console de page ;
les erreurs de lecture continuent à traverser le vrai événement média du DOM
et la promesse `play()`. La présence d'une factory ouverte ne prouve pas que le
mélangeur système soit audible ou que les haut-parleurs soient activés.

Le worker reçoit les variables de session nécessaires à PulseAudio/PipeWire
depuis l'hôte. Il garde sa frontière de processus ; aucune ressource audio du
desktop n'est exposée directement au JavaScript. Il conserve notamment le
serveur, le chemin du cookie, le fichier client et la sortie Pulse explicitement
choisis. Sans serveur ou fichier client explicite, un socket existant
`$XDG_RUNTIME_DIR/pulse/native` fournit l'adresse locale `PULSE_SERVER`. Le
répertoire HOME et les autres identifiants du shell ne sont pas copiés.

## Validation reproductible

Les scénarios de test natifs construisent un WAV PCM et une vidéo WebM pour
vérifier le vrai décodage GStreamer. Ils visent la progression de l'horloge Web Audio,
la suspension, le callback de fin, le seek, pause/reprise, mute/volume, des
images BGRA distinctes, les samples non nuls à la fréquence demandée et la
fermeture d'un lecteur attendant son réseau.

```sh
GENEZ_AUDIO_SINK=fakesink sh engines/genez-servo/dev-local.sh test-runtime \
  --profile browser -p genez-media-gstreamer
GENEZ_AUDIO_SINK=fakesink python3 engines/genez-servo/tests/media_smoke.py \
  .tooling/servo-target/debug/genez-servo --output /tmp/genez-media.json
GENEZ_AUDIO_SINK=fakesink python3 engines/genez-servo/tests/video_smoke.py \
  .tooling/servo-target/debug/genez-servo --output /tmp/genez-video.json
```

Le second test traverse le protocole du vrai moteur : HTMLMediaElement WAV,
promesse `play()`, durée, progression, pause, seek, fin, puis oscillateur WebAudio
avec gain/analyseur/destination, PCM non nul et horloge croissante. Le bouton est
activé avec des événements pointeur natifs. Aucune API DOM n'est remplacée et
aucun événement de lecture n'est fabriqué.

Le troisième scénario génère localement un WebM VP8 de deux secondes, le charge
dans un vrai `<video>` par data URL et lance sa lecture au pointeur natif. Il
vérifie les métadonnées, la durée, la promesse de lecture, la progression et la
fin, puis compare les pixels RGBA uniquement dans le rectangle vidéo. Les
changements du bouton ou de l'interface ne peuvent donc pas valider à tort la
présentation des images. Aucun serveur HTTP ni téléchargement externe n'est
nécessaire.

Les binaires identifiés dans les rapports de validation précédents ont passé
les deux intégrations.
Le [rapport audio](validation/media-after.json) couvre un WAV de deux secondes,
une pause, un seek à 1,5 seconde et la fin, puis un oscillateur Web Audio avec
gain, analyseur et destination à 48 kHz produisant du PCM non nul. La fermeture
conserve une horloge finie, résout sa promesse et garde cette horloge inchangée
après 120 ms. Le [rapport vidéo](validation/video-after.json) valide les
métadonnées 160 × 96, la lecture déclenchée au pointeur, la position finale et
24 images vidéo distinctes parmi 51 captures natives.

La validation du backend asynchrone est conservée dans
[media-hardware-core.json](validation/media-hardware-core.json) : seek réel,
reprise immédiate depuis `onended`, promesse résolue, progression après reprise,
PCM Web Audio non nul et fermeture réussissent avec `fakesink` explicite.
[video-hardware-core.json](validation/video-hardware-core.json) distingue les
24 images VP8 réellement peintes dans le rectangle vidéo.

Les sondes de sortie automatique héritent au contraire de la session sans
sélectionner `fakesink`. Dans cet environnement, aucune factory physique n'est
confirmée. Malgré l'ouverture audio bloquée, la
[sonde HTML](validation/audio-output-environment.json) conserve les clics,
les évaluations et les timers, puis termine normalement. La
[sonde Web Audio](validation/webaudio-output-environment.json) conserve aussi
`resume`, la consultation de `currentTime` et la résolution de `close()` ;
elle termine normalement. Le
[témoin avant isolation](validation/webaudio-output-before-async.json) restait
bloqué dans le constructeur et nécessitait une terminaison forcée. Ces rapports
identifient les binaires testés par SHA-256 ; ils démontrent l'isolation du
périphérique, sans revendiquer de son audible.

Ces tests en `fakesink` ne prouvent pas l'audibilité des haut-parleurs. Un environnement isolé sans accès aux sockets audio
ou à `/dev/dri` ne permet pas de valider la sortie physique ou l'accélération
matérielle. Le même test en `GENEZ_AUDIO_SINK=pulsesink` dans une session desktop
accessible permet de tester aussi la connexion à cette sortie.

## Streaming adaptatif natif

Le fork expose `MediaSource`, `SourceBuffer` et `SourceBufferList` en Standard,
avec JavaScript activé et la bibliothèque MSE vérifiée disponible. Les URL
`blob:` et `srcObject` raccordent ces sources au vrai lecteur HTML. Les octets
proviennent des API réseau du document ; GStreamer ne reçoit aucune URL. Les
politiques CSP `media-src` restent appliquées aux URL d'objet.

Le backend Rust [`mse.rs`](../engines/genez-servo/media-backend/src/mse.rs)
sépare les opérations des buffers du worker de lecture. Les pistes audio et
vidéo alimentent un pipeline avec une horloge commune, les décodeurs installés,
la sortie audio habituelle et le renderer vidéo natif. Les événements
`updateend` correspondent à la fin réelle du traitement des segments. La
suppression de plages retire les images codées et leurs dépendances de
décodage ; l'annulation réinitialise le parseur. Les générations empêchent
les retours tardifs d'une source détachée de modifier son successeur.
La disponibilité suit l'horloge de présentation des sorties, plutôt que les
samples déjà poussés en avance vers les décodeurs. Cela évite un arrêt prématuré
après un seek alors que les données sont encore tamponnées. Un second appel à
`play()` pendant la lecture conserve aussi son état, au lieu de provoquer une
pause native.

La bibliothèque locale est un fork limité de GStreamer MSE 1.28.2 sous LGPL,
avec [sources, licence et provenance](../engines/genez-servo/media-backend/native-mse/).
Son SONAME distinct `libgstmse-genez-1.0.so.0` et son marqueur de version
empêchent de charger accidentellement la bibliothèque amont, dont certaines
opérations étaient incomplètes. Elle complète les bibliothèques GStreamer
système. Pour provisionner ses headers et la compiler localement :

```sh
sh engines/genez-servo/media-backend/native-mse/build-local.sh --test
# Les compilations suivantes peuvent rester hors ligne.
sh engines/genez-servo/media-backend/native-mse/build-local.sh --offline
```

Le processus admet huit sources, quatre buffers par source et au plus 8 Mio
par appel `appendBuffer`, avant copie des données JavaScript. Les parseurs et
les données codées disposent de quotas supplémentaires. Ces budgets ne sont
pas une limite exacte de la mémoire globale des décodeurs.
`MediaSource.isTypeSupported()` croise le conteneur MSE et les décodeurs
réellement installés ; aucun support H.264, AAC ou AV1 n'est annoncé par
présomption. Le registre d'URL MSE est actuellement limité au document créateur.
MSE en DedicatedWorker, `changeType`, DRM/EME et la conformité intégrale aux
spécifications ne sont pas revendiqués.

```sh
GENEZ_AUDIO_SINK=fakesink \
LD_LIBRARY_PATH=.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu \
python3 -B engines/genez-servo/tests/mse_smoke.py \
  .tooling/servo-target/debug/genez-servo --output /tmp/genez-mse.json
```

Ce scénario utilise des pistes VP8 et Opus distinctes, des segments de 701
octets dans des vues typées décalées, de vrais clics et les pixels du seul
rectangle vidéo. Il vérifie aussi le seek, la suppression effective de plages,
l'annulation et le détachement. Les scénarios `mse_lifecycle_smoke.py` et
`mse_playback_lifecycle_smoke.py` couvrent séparément les politiques CSP,
les événements, la révocation et le rattachement.

## Limites connues

Ce lot apporte la lecture HTML et le graphe WebAudio avec décodeurs installés.
Les paramètres du navigateur affichent le backend audio disponible et le pilote
de rendu réellement identifié, ainsi que les capacités et l’horloge native.
Web Animations reste désactivé car son implémentation Servo 0.7 est incomplète ;
les animations CSS et `requestAnimationFrame` sont distincts de cette API.
WebGL 1/2 sont compilés par défaut avec ANGLE ; leur fonctionnement dépend du pilote. WebGPU reste absent.
Il n'ajoute pas DRM/EME, WebRTC, la capture micro/caméra
ou le routage MediaStream. Les sites qui exigent ces fonctions restent limités
par le support Servo correspondant. `canPlayType` vérifie le démultiplexeur du
conteneur et les vrais décodeurs enregistrés dont les caps acceptent les codecs
demandés. Les paramètres `codecs=` inconnus, mal formés, incompatibles avec le
conteneur ou sans décodeur sont refusés. Un résultat `maybe` reste conservateur :
une famille de codecs disponible ne garantit pas chaque profil, niveau ou flux
particulier. Les factories et leurs caps sont interrogées par l'API publique
[GstElementFactory](https://gstreamer.freedesktop.org/documentation/gstreamer/gstelementfactory.html).

YouTube utilise généralement des segments audio/vidéo adaptatifs pilotés par
Media Source Extensions. Le raccordement natif ci-dessus apporte cette
fonction manquante, mais ne prouve pas à lui seul que toutes les dépendances
du lecteur YouTube fonctionnent. La vérification du site en ligne reste
distincte des tests locaux. Aucun flux privé n'est extrait pour contourner
son lecteur.

IntersectionObserver v1 est activé avec JavaScript pour les sites qui chargent
leurs blocs lorsqu'ils deviennent visibles. Le smoke
`tests/intersection_smoke.py` vérifie de vraies entrées de rendu, le passage hors
écran, un seuil de 50 %, `rootMargin`, le défilement natif et l'arrêt des
observations. Cette API ne remplace pas MSE ; IOv2 et plusieurs cas de clipping
interdocuments restent incomplets dans Servo.

`createMediaElementSource` est refusé explicitement dans cet adaptateur. Le nœud
Servo 0.7 associé conserve actuellement tous les samples décodés dans un buffer
croissant ; l'activer demande d'abord un buffer circulaire borné et une gestion
de la cadence entre horloges. Les AudioBuffer, oscillateurs, gains, analyseurs et
la lecture HTML normale n'empruntent pas ce chemin.

Le transfert vidéo est une copie BGRA CPU vers Servo. La présence d'un décodeur
matériel GStreamer ne prouve pas que ce lecteur l'a sélectionné ; ce lot ne
promet pas un partage de textures vidéo sans copie entre processus.
