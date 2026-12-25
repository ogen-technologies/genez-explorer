# Conception initiale du confinement des moteurs

> Mise à jour du 15 décembre 2026. Ce document conserve la conception initiale. Le [guide du runtime](../implementation/browser-runtime.md) décrit les protections effectivement disponibles et les limites de la première intégration Linux.

La v1.0.0 utilise le lanceur commun. Le confinement Linux est obligatoire en production. La [qualification matérielle](qualification.md) reste à effectuer. Le plan ci-dessous décrit les étapes d’origine.

La [décision ADR 0001](../decisions/0001-worker-confinement.md) retient Linux x86_64 en première cible. Le résultat attendu est vérifiable : un worker peut interpréter une page, exécuter JavaScript et produire ses pixels, mais ne peut pas lire un secret du profil utilisateur, écrire sur disque, ouvrir une connexion directe ou lancer un programme. Les limites liées au noyau partagé et aux métadonnées restent explicites.

## 1. Périmètre de livraison

Le lot couvre ensemble : lanceur commun, bootstrap des trois workers actuels, confinement Linux, état de protection par génération, inventaire initial isolé pour Servo et suppression du décodage PNG dans l’infrastructure parent.

POST/PUT, cookies Servo, stockage persistant, nouveaux moteurs graphiques et sandbox Windows/macOS sont des lots ultérieurs. Le moteur interne garde ses parseurs HTML/CSS/layout dans le parent ; l’interface doit distinguer « JavaScript Boa confiné » et « chemin Servo confiné ». Aucun état global ne prétendra confiner tous les parseurs de Genez.

Les livraisons intermédiaires ne modifient pas la protection par défaut. Le basculement obligatoire n’intervient qu’après validation des moteurs et des frontières du parent. Aucun téléchargement volumineux, nouveau fork Servo ou compilation complète n’est requis pour cette conception.

## 2. Répartition des responsabilités

```mermaid
flowchart TD
    UI[Desktop et CLI : composition] --> App[Application : sessions et état de protection]
    UI --> Launcher[Infrastructure : WorkerLauncher partagé]
    App --> Ports[PagePort / ScriptPort / DocumentAnalysisPort]
    Ports --> Adapters[Adaptateurs de processus]
    Adapters --> Launcher
    Launcher --> Worker[Processus worker]
    Worker --> Boot[genez-sandbox : bootstrap avant contenu]
    Boot --> Engine[Servo / Boa / inventaire HTML]
    Engine --> Wire[genez-worker : messages bornés et RGBA]
    Wire --> Adapters
    Adapters --> App
    Engine --> Broker[Demandes HTTP au courtier parent]
```

| Composant | Possède | N’importe pas |
| --- | --- | --- |
| `genez-domain` | Règles Web, analyse, historique | Syscalls, processus, bibliothèques Linux |
| `genez-application` | Identité/génération, ports, état de protection affichable | Backend Landlock/seccomp, chemins de bibliothèques |
| Nouveau `genez-worker` | Enveloppes, rôles, codes d’erreur, framing borné | Application, Servo, Boa, Linux |
| Nouveau `genez-sandbox` | Bootstrap, règles OS par rôle, détection effective | Navigation, HTTP, GUI, DOM |
| `genez-infrastructure` | Lancement, actifs autorisés, watchdog, récupération, transport et courtier | Politique de fichiers reçue d’une page |
| Exécutables | Composition des exigences et branche worker avant GUI/réseau | Désactivation du confinement depuis JavaScript |

Le partage utilise des structures encapsulées et des traits aux frontières remplaçables. Un lanceur concret immuable suffit ; aucune hiérarchie de classes ni plugin de règles dynamiques n’est nécessaire.

## 3. Contrats à introduire

Les signatures suivantes sont des contrats de conception, pas du code déjà compilé.

```rust
// genez-worker : types partagés, sans dépendance applicative ou Linux.
pub enum WorkerRole { Servo, BoaSession, BoaOnce, DocumentInventory }
pub struct WorkerIdentity { pub tab: u64, pub generation: u64 }
pub struct LaunchId(pub [u8; 16]);
pub struct WorkerContext {
    pub protocol: u16,
    pub role: WorkerRole,
    pub identity: WorkerIdentity,
    pub launch_id: LaunchId,
}
pub enum BootstrapReply { Confined(ConfinementReport), Refused(LaunchErrorCode) }

// genez-sandbox : uniquement appelé dans le worker, avant ses threads.
pub fn enter_worker(spec: TrustedBootstrap) -> Result<ConfinementReport, SandboxError>;

// Infrastructure : appelé par l’acteur, jamais en attente sur le thread UI.
pub struct WorkerLauncher { /* exigences et actifs privés */ }
pub struct ManagedWorker<State> { /* bail du processus, pipes privés */ }
impl WorkerLauncher {
    pub fn spawn(&self, spec: LaunchSpec)
        -> Result<ManagedWorker<Starting>, WorkerLaunchError>;
}
```

Les transitions consomment `ManagedWorker<Starting>`, puis produisent `ManagedWorker<Confined>` et `ManagedWorker<Running>`. Seul l’état `Running` expose l’envoi d’un document. Le bail interne assure arrêt et récupération même si une transition échoue ; ses champs `Child` et pipes restent privés. Cette restriction de construction évite un envoi prématuré par un appelant.

`LaunchSpec` décrit un rôle, une session et les exigences de composition. Il ne contient pas le HTML. Les chemins et règles de fichiers sont résolus par le lanceur depuis une configuration de confiance ; ils ne viennent ni de `SecuritySettings`, ni de `PageOpen`, ni d’un message Web.

`ConfinementReport` contient version de profil, ABI appliquée, présence effective du filtre, identité de lancement et empreinte des règles. Les chemins, environnement et erreurs système détaillées restent hors journal utilisateur. Les erreurs publiques sont typées : `UnsupportedPlatform`, `RequiredCapabilityMissing`, `InvalidAssets`, `BootstrapTimeout`, `ProtocolMismatch`, `ProtectionRefused`, `EngineStartupFailed`.

Dans l’application, ajouter un état `Pending`, `Confined`, `Stopped` ou `Failed`, avec portée `ServoPage`, `BoaJavascript` ou `DocumentInventory`. Un événement `PageEvent::Protection` couvre Servo. Un flux de statut borné de `ScriptPort` couvre Boa sans ajouter d’informations OS dans le résultat DOM `ScriptOutput`. Les adaptateurs traduisent les types wire en types applicatifs.

## 4. Bootstrap et cycle de vie

```mermaid
stateDiagram-v2
    [*] --> Starting
    Starting --> Confined: bootstrap accepté et restrictions appliquées
    Confined --> Initializing: parent valide version / rôle / session / lancement
    Initializing --> Running: EngineReady
    Running --> Stopping: navigation / arrêt / purge / fermeture
    Starting --> Stopping: refus / délai / annulation
    Confined --> Stopping: erreur / annulation
    Initializing --> Stopping: erreur / délai / annulation
    Running --> Stopping: crash / protocole invalide / watchdog
    Stopping --> Reaped: processus récupéré
    Reaped --> [*]
```

1. L’acteur réserve sa capacité et crée les pipes. Le processus reçoit un environnement minimal, un répertoire courant contrôlé et aucun terminal ou bus de session.
2. La première branche de l’exécutable lit uniquement un message de bootstrap versionné, borné à 16 Kio et soumis à un délai. Aucun HTML, CSS, script, image ou police téléchargée n’est accepté dans cette phase.
3. Le bootstrap ferme les descripteurs hors 0/1/2 et descripteurs de bootstrap explicitement possédés. Les FD utilisés pour construire Landlock sont fermés avant acquittement. Un contrôle préalable refuse une application tardive après création inattendue de threads.
4. Il prépare les limites et la mort avec le parent, applique `no_new_privs`, les restrictions de fichiers puis le filtre système. Il vérifie les retours d’application. Une règle requise indisponible produit un refus, jamais une protection partielle silencieuse.
5. Le parent reçoit `Confined`, vérifie l’identité complète et les propriétés OS observables. Le compte rendu ne remplace pas les tests de restrictions ; le nonce corrèle ce lancement, sans attestation cryptographique.
6. Le parent autorise l’initialisation du moteur. Le thread de lecture Servo et `ServoActor::new` sont créés seulement maintenant. Après `EngineReady`, l’acteur peut transmettre `Open`.
7. Tout échec ferme les pipes, termine le worker et le récupère. La capacité n’est rendue qu’après récupération. Le thread UI signale l’annulation sans attendre cette opération.

Un filtre ou `no_new_privs` déjà hérité de l’environnement hôte ne prouve pas l’application du profil Genez. Le bootstrap applique toujours ses propres règles et vérifie leur résultat ; constater seulement `Seccomp: 2` n’autorise pas l’état `Confined`.

Le budget de démarrage Servo reste de 10 s au total, dont au plus 2 s pour le bootstrap. Boa conserve ses délais actuels de 3 s, bootstrap compris. L’inventaire a un délai de 3 s. Ces valeurs seront mesurées sur les machines CI cibles ; aucun allongement automatique après échec.

Les entrées `--page-worker`, `--script-worker` et `--broker-worker` doivent toutes passer par ce chemin. Le lancement direct d’un ancien worker ne peut pas satisfaire le nouveau protocole. Aucun repli automatique vers Boa ou un processus non confiné ne suit une erreur de protection. Un éventuel mode de développement non confiné doit être explicite dans la composition et affiché comme tel, jamais proposé comme réparation automatique.

## 5. Profils Linux

| Capacité | Servo logiciel | Boa | Inventaire HTML |
| --- | --- | --- | --- |
| Entrées/sorties | Pipes parent, stderr contrôlé | Identique | Identique |
| Lecture de contenu de fichiers | Bibliothèques, OSMesa/LLVM, polices système et configuration retenues | Actifs réellement nécessaires | Actifs réellement nécessaires |
| HOME, dépôt, `/run/user`, affichage et bus | Aucun droit de lecture de contenu accordé | Identique | Identique |
| Écriture persistante | Refusée | Refusée | Refusée |
| TCP/UDP IPv4/IPv6, Unix externe, netlink | Refusés ; réseau via courtier seulement | Refusés | Refusés |
| Exécution et nouveaux processus | Refusés après bootstrap | Refusés | Refusés |
| Threads | Autorisés sous conditions | Selon besoins mesurés | Selon besoins mesurés |
| Mémoire exécutable | JIT SpiderMonkey/LLVM autorisé selon filtre testé | Pas de besoin de JIT annoncé | Pas de besoin annoncé |

Les autorisations Landlock ciblent les actifs canoniques requis, jamais HOME ou tout le dépôt en lecture seule par commodité. Le profil bloque les droits de modification pertinents, y compris création, troncature, renommage et suppression. Les permissions de lecture ne doivent pas implicitement accorder l’exécution d’autres programmes.

Seccomp repose sur une liste d’appels permis par architecture. Le profil traite explicitement `socket`, `connect`, `socketpair`, `execve`, `execveat`, `fork`, `vfork`, `clone`, `clone3`, `ptrace`, `process_vm_*`, `pidfd_getfd`, `open_by_handle_at`, `io_uring_setup`, montages, namespaces et BPF. Les mécanismes d’évasion ne sont pas autorisés simplement pour faire démarrer le moteur. Les refus attendus peuvent retourner une erreur ; une convention d’architecture inconnue provoque l’arrêt.

`clone` conserve seulement les créations de threads validées. `clone3`, dont les options sont dans une structure pointée, exige une stratégie explicite : retour `ENOSYS` et repli testé, ou refus du profil si la libc cible ne fonctionne pas ainsi. Le JIT et OSMesa sont testés sous le filtre réel ; une interdiction générale de `mprotect(PROT_EXEC)` n’est pas compatible avec le moteur actuel.

Les signaux vers d’autres domaines sont restreints. Les usages de signalisation interne restent possibles uniquement selon la politique mesurée. `RLIMIT_CORE=0`, limite de FD et comportement à la mort du parent complètent le filtre ; le parent vérifie également la course où il disparaît pendant l’installation de ce comportement.

La limite RSS Servo reste une surveillance réactive, pas un `RLIMIT_AS` équivalent. `RLIMIT_NPROC` ne devient pas un plafond par page. Une limite mémoire dure et un budget de processus agrégé exigent une délégation cgroup disponible et testée. Avec un futur wrapper, `ManagedWorker` doit mesurer le domaine réel, pas supposer que `Child::id()` est le PID moteur.

## 6. Transport de frames sans décodeur dans le parent

Le live passe à un framing binaire v2 commun. Les contrôles restent du JSON borné dans leur payload ; les frames utilisent un payload RGBA8 brut, sans base64. Le plafond JSON de 8 Mio ne doit pas être relevé à 32 Mio pour y faire entrer une image.

En-tête fixe de 64 octets, encodé explicitement en little-endian, sans `transmute` ni disposition de structure native :

| Champ | Taille |
| --- | --- |
| Magic `GNZ2` / version / type / flags | 4 / 2 / 1 / 1 octets |
| Longueur payload / longueur extension | 4 / 4 octets |
| Identifiant de requête / onglet / génération | 8 / 8 / 8 octets |
| Identifiant de lancement / séquence | 16 / 8 octets |

Une frame porte une extension fixe de 16 octets : largeur, hauteur, stride, format RGBA8 et trois octets réservés nuls. Le parent valide magic, version, type, flags, état, identité, requête attendue, séquence et longueurs avant allocation. Les dimensions doivent être non nulles, au plus 4 096 par côté et 8 388 608 pixels. `stride == width * 4` et `payload_len == stride * height` sont vérifiés par multiplications contrôlées. Maximum RGBA : 32 Mio.

Une seule capture par worker peut être en vol. Les notifications de frame sont regroupées ; une réponse non sollicitée ou invalide ferme le worker. Aucune resynchronisation opportuniste d’un flux malformé. Les événements d’une génération fermée ne sont jamais publiés.

Prévoir une réservation agrégée pour les buffers RGBA et staging contrôlés par l’application, cible initiale 192 Mio, et au plus quatre images retenues dans les caches de présentation. Les frames d’onglets inactifs sont évincées avant une nouvelle réservation ; manquer de capacité diffère une capture sans bloquer l’UI. Mesurer séparément les copies egui et la mémoire du pilote : ce budget n’est pas un plafond RSS/GPU global. Ne pas promettre un gain de débit avant comparaison PNG/RGBA ; le brut supprime un codec mais augmente parfois le trafic.

Le superviseur réserve les octets avant chaque demande de capture ; le header ne peut annoncer plus que cette réservation. Un bail accompagne le buffer jusqu’à sa dernière référence, y compris acteur, output, onglet et UI. Rejet, EOF, annulation et timeout rendent la réservation par `Drop`. Compter les entrées de cache ne suffit pas à borner les allocations encore référencées. Le staging contrôlé reçoit un bail distinct ; une copie interne egui dont la durée de vie n’est pas observable reste une mesure séparée, sans garantie de plafond artificielle.

Le contrat applicatif `PageFrame` reste RGBA immuable, avec pixels encapsulés pour que leur référence partagée conserve obligatoirement le bail ; l’accès aux octets se fait par emprunt. `decode_frame` et le décodeur PNG disparaissent de `genez-infrastructure`. L’export PNG explicite peut encoder une frame RGBA validée ; il ne réintroduit pas le décodage d’un format fourni par un worker. Aucun transport mémoire partagée ou GPU n’est ajouté à ce lot.

## 7. Inventaire initial hors parent

Introduire `DocumentAnalysisPort`, appelé depuis les workers applicatifs, avec entrée HTML bornée à 2 Mio, URL finale et identité de session. Un rôle `DocumentInventory` de `genez-inspect` réalise une analyse statique sans JavaScript, réseau ni calcul de layout. Il ne démarre jamais Boa pour une page Servo.

La sortie est un DTO `InitialDocumentInventory`, pas un DOM ou un faux `Document` de rendu : titre borné, compteurs estimés, au plus 64 noms de métadonnées et 1 000 déclarations de ressources, taille totale de réponse au plus 512 Kio. Les valeurs de métadonnées et cookies ne sont pas exportées. Le parent valide tailles, catégories et URL, applique sa propre rédaction des données privées et conserve les décisions réseau dans le courtier. L’inventaire n’accorde aucune permission.

`Tab` distingue `initial_inventory` du `document` utilisé par le moteur interne. `NavigationReport` ne transporte plus de snapshot DOM/CSS pour le chemin Servo. Analyse et CLI adoptent cette distinction ; un inventaire n’est ni le DOM vivant ni une mesure RSS.

La résolution de navigation publie l’URL finale et l’historique avant la présentation de frames. L’inventaire peut arriver après le premier rendu : événement séparé, clé de génération vérifiée, titre vivant jamais écrasé. Le parent doit traiter la résolution avant de rendre visible cette session ; ne pas créer une course entre deux files indépendantes.

L’inventaire utilise au plus deux processus ponctuels et une file bornée de huit travaux, distincts des quatre processus Servo. Annulation, échec ou saturation n’ouvrent pas un parseur de secours dans le parent. Un inventaire indisponible produit un état explicite ; il ne change pas les règles réseau ou le statut du moteur.

## 8. Incréments et fichiers

| Incrément | Modifications principales | Porte de sortie |
| --- | --- | --- |
| I1 — Contrats et preuve native | `crates/genez-worker/`, `crates/genez-sandbox/`, probe natif de test et profils Linux versionnés | Refus effectifs fichiers/sockets/processus depuis le bootstrap ; threads permis ; erreurs explicites si mécanisme absent |
| I2 — Lancement commun | `genez-infrastructure/src/worker_launcher.rs`, `managed_worker.rs`, migration de `scripts.rs`, `sessions.rs`, `page_process.rs` et constructeurs `pages.rs` | Trois chemins migrés, zéro document avant bootstrap, annulations et récupération déterministes |
| I3 — Moteurs et état applicatif | Entrées `genez-script/src/lib.rs`, `engines/genez-servo/src/main.rs`, protocole et composition desktop/CLI ; `PageEvent::Protection` et statut Boa | Vrais Boa/Servo sous filtre, JIT/OSMesa/polices fonctionnels, aucun état de protection trompeur |
| I4 — Frontières du parent | Transport v2, lecteur RGBA, quotas de frames ; `DocumentAnalysisPort`, worker d’inventaire, `navigation.rs`, `browser.rs`, vues Analyse/CLI | Plus de décodage PNG ni `WebEngine::render` parent sur chemin Servo ; rendu, export et analyse conservés |
| I5 — Activation et livraison | CI Linux, smokes réels, métriques et docs ; exigence obligatoire par composition | Matrice ci-dessous verte, actifs distribuables et mesure des coûts ; autres plateformes signalées comme non prises en charge |

I1 précède toute migration. I2/I3 sont validés sur Boa puis Servo, sans déclarer le lot livré avant migration des trois chemins. I4 est obligatoire avant d’annoncer la nouvelle frontière Servo complète. I5 active le comportement obligatoire ; aucune case de l’interface Web ne le désactive.

Les adaptateurs restent compatibles avec `SessionKey`, l’annulation et les tombstones existants. Les protocoles worker v1 ne sont pas négociés en secours sous exigence de confinement ; scripts Python, tests et aide CLI migrent explicitement vers v2. Les profils allégés de compilation et le script de nettoyage restent conservés.

## 9. Critères d’acceptation

Les sondes adverses sont des exécutables natifs utilisant le même bootstrap que les moteurs. Des échecs d’API JavaScript ne suffisent pas à démontrer un refus du noyau.

| Vérification | Résultat exigé |
| --- | --- |
| Fichier canari hors actifs autorisés, HOME et dépôt | Lecture de contenu refusée, y compris depuis un thread créé après bootstrap |
| Création, écriture, troncature, renommage et lien vers un secret | Refus, aucun fichier persistant créé |
| FD canari ouvert dans le parent | Aucun accès depuis le worker, même si son numéro est deviné |
| Variable secrète, proxy, DISPLAY, bus utilisateur | Valeurs absentes de l’environnement worker |
| TCP/UDP IPv4/IPv6, Unix externe et canaux alternatifs | Refus directs ; même page fonctionnelle via courtier HTTP parent |
| Exec/fork/clone créant un processus, inspection/signal au parent | Refus ; threads légitimes et signalisation interne testés |
| ABI ou mécanisme obligatoire indisponible, protection partielle | Erreur typée ; aucun document envoyé, aucun worker de secours |
| Rôle/version/session/lancement/séquence incorrects | Rejet avant interprétation ou publication |
| Frame excessive, overflow, stride incohérent ou réponse non sollicitée | Rejet avant allocation du payload et arrêt du worker |
| Lecteur de protocole recevant des entrées arbitraires | Pas d’allocation non bornée, de panique ni de reprise ambiguë |
| Arrêt/purge à chaque étape du bootstrap, crash et double fermeture | Pas d’orphelin, capacité rendue après récupération, génération suivante fonctionnelle |
| HTML et PNG sur chemin Servo | Test espion : aucun parseur HTML/CSS/layout ni décodeur PNG parent appelé |
| Modules, CSS, JIT, OSMesa, polices, clics, CORS, SRI et stockage | Scénarios réels existants adaptés et réussis sous confinement |
| Métadonnées et protection | Pas de valeurs privées dans l’audit ; état confiné issu du lancement courant uniquement |
| Onglets internes et Servo | Portées de protection distinctes ; aucune régression de génération ou fallback visuel |
| Mémoire et latence | Buffers contrôlés bornés ; mesures avant/après démarrage, commande et frame, sans promesse 60 fps |

La CI des contrats purs ne compile pas Servo. Les tests de restrictions Linux sont obligatoires sur un hôte compatible dédié : absence de capacité y échoue, elle ne transforme pas le test en succès ignoré. La CI des moteurs natifs est séparée. Les tests de version/refus restent exécutables sur un hôte non compatible.

La validation commence par les crates légères et Boa, puis une seule compilation Servo par configuration validée. Les preuves conservées sont des résultats structurés et quelques captures bornées ; aucun double outil installé ou archive de build n’est ajouté au dépôt pour ce lot.

## Références

- [ADR de confinement](../decisions/0001-worker-confinement.md), [architecture actuelle](../architecture.md), [modèle de menace actuel](../security.md).
- [Landlock : API et héritage](https://docs.kernel.org/userspace-api/landlock.html).
- [Seccomp : filtres, architectures et limites](https://docs.kernel.org/userspace-api/seccomp_filter.html).
- [Compatibilité obligatoire rust-landlock](https://landlock.io/rust-landlock/landlock/trait.Compatible.html).
- [Seccompiler maintenu dans rust-vmm](https://github.com/rust-vmm/rust-vmm/tree/main/seccompiler).
- [Bubblewrap et composition des protections](https://github.com/containers/bubblewrap).
