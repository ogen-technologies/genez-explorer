# Navigation, données du profil et distribution

## Usages disponibles

Le profil conserve ses favoris dans `favorites.xgen`. Une collection enregistrée vide reste vide. La première ouverture sans fichier propose deux favoris par défaut. Les écritures de favoris, de cookies et de session sont regroupées par le service de profils. Une fermeture ou un changement de profil demande un acquittement numéroté. Une erreur de sauvegarde laisse la possibilité de réessayer.

Les champs facultatifs `tags` et `favicon` permettent de lire les anciens favoris sans migration. Les étiquettes sont uniques par favori, sans distinction de casse. Le tableau conserve l’ordre d’affichage de l’accueil. Les icônes sont enregistrées dans le même fichier chiffré, sous forme de pixels RGBA 32 × 32 encodés en base64. Un changement d’adresse retire l’ancienne icône. Une visite peut compléter une icône absente, sans écriture répétée à chaque changement d’une icône animée.

Le moteur envoie les pixels avec l’origine du document. Le processus hôte vérifie le format et la taille avant décodage, puis le contrôleur vérifie la génération et l’origine de l’onglet. Une nouvelle navigation efface l’icône précédente. Le cache graphique de chaque profil contient au plus 96 textures. Aucune adresse de site ne sert de clé de texture.

Les nouvelles protections par phrase secrète ou schéma activent un délai de cinq minutes. Un délai enregistré sur un profil déjà protégé est conservé. Le [minuteur](../../apps/genez-desktop/src/startup/idle.rs) surveille les profils déverrouillés dans la fenêtre, y compris dans le lanceur. Il prend le délai actif le plus court, compte la veille avec `CLOCK_BOOTTIME` sous Linux et traite une échéance dépassée avant toute nouvelle interaction. À expiration, le navigateur ferme les pages et leurs processus. Le service tente de sauvegarder les données, libère les clés et recharge le catalogue verrouillé. Une erreur de sauvegarde peut faire perdre les modifications récentes. La palette et les réglages de présentation restent communs à l’installation.

Quand la restauration est active, `running.xgen` marque une session en cours. Après une interruption, le sélecteur attend le choix des onglets avant de contacter les sites. Fermer le sélecteur sans répondre conserve cette demande pour le prochain démarrage. La page sélectionnée démarre en premier. Les autres attendent leur sélection. Les URL sauvegardées sont celles des navigations confirmées quand elles existent. Les formulaires et les corps de requête ne sont pas rejoués.

L’historique suspendu exclut la liste des onglets récemment fermés et les suggestions locales. `Ctrl+Maj+T` reprend au maximum dix adresses nettoyées avec leur choix de route. Les cookies et les favoris ont des politiques indépendantes. Les opérations de purge n’effacent pas les fichiers que l’utilisateur a enregistrés hors du navigateur.

## Contrôles de page

Les messages `Action` et `Notice` sont validés dans les deux sens. La révision de page associe onglet et génération. Le bureau réinitialise ses contrôles à chaque changement de génération ou d’adresse confirmée. Un nouveau document dans un même WebView invalide les demandes natives précédentes.

| Fonction | Portée et limites |
| --- | --- |
| Recherche | `Ctrl+F`, recherche sans distinction de casse dans les nœuds texte du corps du document. Décalages UTF-16. Au plus 128 caractères saisis, 100 000 nœuds, 2 097 152 unités UTF-16 inspectées et 10 000 correspondances. Les cadres et les correspondances à cheval sur plusieurs nœuds restent hors périmètre. |
| Zoom | De 50 à 300 % par WebView, par pas de 10 points. `Ctrl+0` restaure 100 %. |
| Défilement | La barre verticale apparaît à droite de la page quand le document peut défiler. Le clic sur la piste et le glissement ciblent le document principal. Les listes et cadres intégrés conservent leur défilement propre. |
| Liens | Survol, clic central ou `Ctrl+clic` sur un lien HTTP(S). L’onglet créé reprend le choix de route de l’onglet source. |
| Formulaires | Liste simple de 512 choix au plus. Authentification HTTP réservée au réseau natif et à la même origine HTTPS confirmée, hors proxy. Aucun enregistrement des identifiants de site. |
| Saisie | Composition IME et collage envoyés à la page qui a le focus. Une copie ou coupe autorise un retour texte de 64 Kio au plus pendant une seconde. Pas de lecture libre du presse-papiers par la page. |
| Restrictions | Le panneau de confidentialité peut bloquer la copie, refuser une demande d’authentification ou masquer la commande d’enregistrement contextuelle pour une origine. Ces choix durent la session du profil. Les permissions natives sensibles restent refusées. |

La recherche et l’arrêt passent par deux commandes réservées du canal interne de Servo. Le thread de script les intercepte avant l’évaluation JavaScript. Le texte cherché n’est jamais interpolé dans un programme de la page.

### Focus et renouvellement de l’image

Le bureau associe le focus du clavier à l’onglet, à la génération de la session et au document. Quitter la surface avec le pointeur libère les boutons de souris. Une notification `ImeEvent::Disabled` peut suivre chaque caractère composé sous Linux. Elle termine uniquement une composition encore ouverte. Demander à Servo de masquer le clavier virtuel à ce moment déplacerait le focus du champ vers la page.

Une navigation peut remplacer le document sans changer de processus. `DocumentStarted` retire les images en attente et les informations de défilement du document précédent. Le compteur de révisions des images continue de croître. Lorsque Servo remplace la racine de l’arbre de rendu, il invalide le tampon conservé et redessine toute la surface. Les images suivantes peuvent à nouveau limiter les mises à jour aux régions modifiées.

Lors d’une capture demandée par le bureau, Servo lit la position et la proportion visible dans l’arbre de défilement. Le processus transmet uniquement les changements. Le bureau dessine la barre par-dessus la surface CPU ou GPU, sans modifier la largeur CSS du document. La commande `SeekRoot` accepte une position comprise entre 0 et 1. Servo recalcule la destination à partir de la hauteur actuelle du document.

## Fichiers téléchargés

Ouvrir `Ctrl+J` ou choisir **Enregistrer sous…** dans le menu contextuel. Donner une URL HTTP(S) et un chemin absolu vers un nouveau fichier visible dans un dossier existant. Le navigateur n’ouvre pas le fichier après réception.

- Le parent gère les écritures. Il refuse le répertoire du coffre, limite la file à deux transferts simultanés et borne chaque fichier à 1 Gio. Il garde au plus douze entrées en mémoire.
- Le transfert utilise la route de l’onglet au lancement et ignore les cookies de navigation. Un site qui exige une session connectée peut refuser la requête.
- La politique est évaluée à chaque saut avec cinq redirections au maximum. Un passage de HTTPS à HTTP est refusé. Un transfert demande des octets sans encodage de contenu et applique un délai de 60 secondes par requête.
- Deux reprises automatiques au maximum sont possibles pendant un transfert interrompu si le serveur a annoncé une taille et un ETag fort. La réponse doit confirmer le même ETag, le statut 206, la plage exacte et la longueur restante.
- Un fichier temporaire privé est synchronisé et publié sans écrasement. Annuler empêche sa publication. Le nettoyage attend la fin d’une lecture bloquée. Un arrêt brutal du système peut laisser un fichier temporaire. La reprise après redémarrage et la capture automatique de toutes les réponses HTTP pièces jointes restent à réaliser.

## Processus et réseau

Le contrat `genez-worker` est en version 3 avec une politique de confinement de version 6. La CLI, le bureau et Servo exposent `--worker-protocol` et le contrat complet `--worker-contract`. Le desktop refuse un moteur incompatible. Les images vivantes utilisent des pixels validés, des mises à jour différentielles ou des surfaces GPU. Le décodage PNG a été retiré du port de page parent.

Standard et Équilibré conservent la pile HTTP, TLS et WebSocket de Servo. Le service de site du parent ouvre les connexions TCP directes ou routées. Lecture filtrée et Strict utilisent le courtier HTTP et un processus séparé pour l’inventaire HTML initial. Ce dernier renvoie un titre, un nombre de nœuds, des noms de métadonnées et des références de ressources bornées. Le laboratoire interne conserve ses parseurs HTML et CSS dans le parent.

Le transport direct filtre les adresses obtenues à la résolution. Un passage explicite entre un hôte public et une adresse locale crée un autre contexte natif. Un proxy résout lui-même les noms distants. Le navigateur ne peut pas vérifier l’adresse finale choisie derrière un tel proxy.

### Confinement Linux

Le navigateur détient le runtime de pages. Les [threads de navigation](../../crates/genez-application/src/runtime.rs) en attente ne gardent qu’une référence faible. Ils acquièrent une référence forte pour traiter une navigation et la relâchent avant de publier le résultat. Si le runtime a disparu, ils abandonnent le travail.

La fermeture d’un onglet signale l’arrêt à son superviseur sans attendre sur le fil de l’interface. Le superviseur arrête son enfant et récupère son état de sortie. Lors de la destruction du [runtime de pages](../../crates/genez-infrastructure/src/pages.rs), Genez attend au plus 250 ms pour l’ensemble des superviseurs, y compris ceux des onglets déjà retirés. Cette attente prend fin dès la sortie du dernier superviseur. Un arrêt brutal peut empêcher ce nettoyage.

Le [lanceur Linux](../../crates/genez-gpu/src/channel/launch.rs) arme [`PR_SET_PDEATHSIG`](https://man7.org/linux/man-pages/man2/PR_SET_PDEATHSIG.2const.html) avec `SIGKILL` dans l’enfant avant `exec`. Il vérifie ensuite que le PID du parent correspond encore à celui relevé avant `fork`. Un changement de parent pendant cette fenêtre interrompt le lancement. Le signal est lié au thread créateur. Ce thread conserve donc la responsabilité de l’enfant jusqu’à sa sortie. Cette règle couvre les rôles Servo, page, script et inventaire ainsi que la sonde GPU.

Après `exec`, le [confinement](../../crates/genez-sandbox/src/lib.rs) vérifie que le signal est toujours armé avant de confirmer le démarrage du processus. Le filtre [seccomp](https://man7.org/linux/man-pages/man2/seccomp.2.html) interdit ensuite sa modification. Cette protection fonctionne même si le moteur ne lit plus son canal de commandes. Elle ne recherche aucun processus par nom et n’agit pas sur les instances déjà lancées.

La compilation locale de production exige Linux x86-64, Landlock ABI 6, seccomp et des sockets Unix. Au lancement, le bureau vérifie dans un thread séparé les rôles script, page, inventaire et Servo sans charger de document. Chaque nouveau processus doit à son tour confirmer son rôle, sa politique et son mode de compilation sur un canal dédié dans les trois secondes. La protection de production reste obligatoire avec `GENEZ_SANDBOX=0`. Seule la compilation de développement utilise `GENEZ_SANDBOX=1` pour activer les restrictions à la demande.

Entre `fork` et `exec`, le lanceur marque tous les descripteurs à partir de 3 avec `close_range(..., CLOSE_RANGE_CLOEXEC)` dans la copie privée de l’enfant. Il conserve les flux standard et autorise explicitement le canal de confirmation ainsi que les éventuels canaux d’image, de navigation et d’audio de Servo. Les outils de polices et de sortie audio ne reçoivent que les flux standard. Un fichier ouvert simultanément par Mesa reste ainsi dans le processus graphique.

Si le filtrage échoue, le lancement s’arrête. Lors de son initialisation, chaque processus confiné contrôle encore les descripteurs reçus et refuse tout descripteur inattendu.

La vérification initiale est silencieuse. En cas d’échec, la navigation et les nouveaux téléchargements sont bloqués. Le bureau ferme les pages actives et annule les transferts. Le bouton [Mode local](../validation/local-mode/local-363-dark.png) apparaît dans la barre de titre du sélecteur de profils, puis à côté de la barre d’adresse du navigateur. Il ouvre le [diagnostic](../validation/local-mode/diagnostic-363-dark.png), où **Réessayer** relance la vérification.

Les profils, les favoris et les sessions en attente de récupération restent accessibles. Après rétablissement, la sélection d’un onglet permet sa reprise.

```sh
./target/debug/genez --diagnostics --json
# Reproduire un fichier ouvert au moment du lancement. Les quatre contrôles doivent réussir.
./target/debug/genez --diagnostics --json 8</dev/null
./target/debug/genez --servo --smoke-test
```

La politique 6 conserve le passage du descripteur de rendu par le canal privé. Servo vérifie le numéro du périphérique reçu. Pour Mesa, le moteur peut énumérer les noms de `/dev/dri` et lire les métadonnées du seul périphérique négocié. Les chemins des périphériques restent interdits.

Avec le pilote propriétaire NVIDIA, le lanceur vérifie le pilote, le bus PCI, le numéro de la carte et les numéros majeurs et mineurs des trois périphériques. Les règles Landlock utilisent les inodes ouverts avec `O_PATH | O_NOFOLLOW`. Seule l’initialisation du contexte peut rouvrir le nœud de rendu choisi et `/dev/nvidiaN` et lire le manifeste GBM. Une seconde politique retire ces accès à tous les threads avant le démarrage de Servo et des services. Cette étape utilise [Landlock TSYNC, ABI 8](https://docs.kernel.org/userspace-api/landlock.html). Son échec arrête le processus. En sélection automatique, une sonde infructueuse conserve le GPU système.

Le pilote rouvre `/dev/nvidiactl` à chaque import DMA-BUF. Le processus NVIDIA conserve donc les droits de lecture, écriture et ioctl sur ce seul nœud de contrôle après initialisation, ainsi que les descripteurs déjà ouverts par le pilote. Cette extension de la surface d’attaque du pilote fait partie du périmètre de la revue de sécurité. Les autres processus et le rendu logiciel ne reçoivent aucun de ces droits. Les nœuds de modeset et les autres cartes restent exclus. `GENEZ_AUTO_OFFLOAD=0` désactive la sélection automatique du GPU dédié.

Depuis la politique 3, le confinement permet à Servo de lister le sous-répertoire privé des alias Fontconfig. Les fichiers visés par ces alias restent soumis aux droits de lecture des répertoires système. Le répertoire parent, le cache et les fichiers privés du sous-répertoire ne reçoivent aucun droit de lecture supplémentaire. L’application crée le répertoire temporaire avec les permissions 0700.

Dans Servo, le parseur principal traite les chargements des documents dotés d’une CSP. Le préchargement spéculatif s’arrête aussi à la lecture d’une balise `meta` qui définit une CSP. Le test HTTP local contrôle le contenu final et l’absence de requête pour le script bloqué dans les deux cas.

Le diagnostic indique le premier rôle en échec et la catégorie d’erreur. Le test court vérifie une page locale. Les pilotes, le noyau et le navigateur parent restent dans le périmètre de confiance. Voir les [preuves de qualification](qualification.md).

## Mémoire et supervision

Le desktop commence avec une capacité de quatre pages. Le coordinateur lit les compteurs Linux toutes les deux secondes environ, hors du thread d’interface. Il tient compte de la mémoire disponible et des contraintes visibles de cgroup v2. Il réserve un huitième de la mémoire, entre 512 Mio et 2 Gio. Le coût estimé d’une page est la plus grande PSS observée majorée de 25 %, entre 512 et 1 536 Mio. Au-delà de quatre, la capacité progresse d’au plus une place par échantillon, jusqu’à huit.

Une pression mémoire libère les réserves d’images et suspend les nouvelles admissions. Le retour à une situation normale demande une marge supplémentaire. Les pages masquées restent vivantes et leur réactivation n’entraîne aucun rechargement automatique. Le délai de surveillance du moteur et la limite individuelle de 1 536 Mio de RSS restent applicables. Un échec terminal invalide la génération et les pixels. Une nouvelle tentative est explicite.

Chaque processus de page suit le temps écoulé depuis son dernier masquage
avec une horloge monotone. Les contrôles existants déclenchent au plus une
purge acceptée par période de masquage. Un changement de sélection, même bref,
annule le délai. Les réponses tardives portent l’identifiant de la commande
de leur génération. La politique ordinaire attend cinq minutes. En cas de
pression signalée par le coordinateur, elle attend au moins une minute.

Avant la demande, deux lectures de `/proc/<pid>/stat` vérifient environ dix
secondes de calme. Une charge moyenne d’au moins 2 % d’un cœur, une mesure
manquante ou une interruption trop longue reportent la tentative de 30 secondes.
Il s’agit d’un indicateur de travail soutenu. Un calcul léger peut continuer
pendant la purge. Le moteur peut aussi différer la demande pour un chargement,
une opération Fetch, une connexion WebSocket, un lecteur audio ou vidéo,
un export ou des images GPU encore en circulation.

WebRender libère les caches qu’il peut reconstruire. Le peintre traite la réponse
sur le thread propriétaire du contexte graphique, même en l’absence de nouvelle
image. Sous Linux avec glibc, il propose alors à l’allocateur de rendre les pages
libres au système si les vues sont toujours masquées. Le processus et le document
restent actifs. La capacité du navigateur en pages vivantes reste donc inchangée.
Aucune opération sur le stockage du site, le cache HTTP ou le profil n’est requise.

Le coordinateur réutilise la RSS du contrôle de sécurité pour les onglets masqués
entre deux mesures détaillées, espacées d’environ 30 secondes hors pression. Pour
l’affichage seul, une ancienne PSS expire après 34 secondes ou si la RSS varie de
plus de 8 Mio. L’admission utilise la mesure courante, avec repli sur la RSS.

Le panneau Analyse additionne les RSS et PSS du parent et des processus de page enregistrés. La RSS peut compter plusieurs fois les zones partagées. Les mesures d’intervalle et de délai d’entrée s’arrêtent au retour de présentation du navigateur. Les pilotes, le balayage physique et la causalité exacte entre l’événement et chaque pixel échappent à cette mesure.

## Préparer une version signée ultérieurement

La procédure suivante reste un outil de préparation. La compilation locale dépend de l’arborescence du projet et de ses bibliothèques. La distribution, la signature officielle sur machine isolée et le dépôt APT sont différés. Ne jamais réutiliser les clés temporaires de test.

Utiliser Python 3.11 ou plus récent et OpenSSL avec Ed25519. Préparer les trois exécutables de confiance au profil `browser`. Conserver la clé privée hors du répertoire des versions. La clé publique doit provenir d’un canal de confiance indépendant. Le script de préparation exécute uniquement les binaires locaux fournis pour lire leur protocole. Les opérations de vérification et d’activation n’exécutent aucun binaire du paquet.

```sh
python3 scripts/browser_release.py stage "$VERSION" --root "$RELEASE_ROOT" --key "$PRIVATE_KEY"
python3 scripts/browser_release.py verify "$VERSION" --root "$RELEASE_ROOT" --key "$PUBLIC_KEY"
python3 scripts/browser_release.py activate "$VERSION" --root "$RELEASE_ROOT" --key "$PUBLIC_KEY"
"$RELEASE_ROOT/current/genez"
```

La commande `stage` utilise par défaut les copies installées sous `debug/`. Elle exige le même contrat de production pour les trois programmes et inscrit sa valeur dans le manifeste de schéma 4. La vérification exige ce schéma. Les versions préparées avec un ancien manifeste doivent être reconstruites et signées avec les notices. La commande crée `versions/$VERSION`, réunit les trois exécutables, les quatre modules Python de la fenêtre multimédia, la [licence](../../LICENSE) et les [notices](../../THIRD_PARTY.md), produit un inventaire CycloneDX des trois résolutions Cargo et signe le manifeste qui contient leurs empreintes SHA-256 et celle du correctif Servo. L’inventaire inclut les dépendances facultatives, de test et de construction. Il ne recense pas les bibliothèques système installées séparément.

L’activation vérifie les empreintes et la signature avant de remplacer atomiquement le lien `current`. Pour revenir en arrière, utiliser `activate` avec l’identifiant d’une version précédente vérifiée. Le retour en arrière concerne les exécutables. Sauvegarder les données avant toute migration de format. Le répertoire des versions doit rester privé et les dépendances natives doivent être disponibles au lancement. Hors des répertoires de compilation, le navigateur de production cherche le moteur dans le même répertoire que son exécutable.

La vérification locale `python3 -B scripts/test_browser_release.py` crée uniquement des clés et fichiers temporaires. Le workflow natif manuel nécessite un runner Linux de confiance portant le label `genez-native` et une variable `GENEZ_TOOLING` qui pointe sur les dépendances provisionnées. Son option GPU exige un moteur qui rapporte un rendu matériel. Le workflow ne publie aucune version.
