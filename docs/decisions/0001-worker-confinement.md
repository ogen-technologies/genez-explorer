# ADR 0001 — Confinement des workers Linux

> Mise à jour du 15 décembre 2026. Ce document conserve la conception initiale. Le [guide du runtime](../implementation/browser-runtime.md) décrit les protections effectivement disponibles et les limites de la première intégration Linux.

Date : 16 octobre 2026.

Le lancement commun et le confinement Linux sont obligatoires pour la compilation de production. La [qualification](../implementation/qualification.md) matérielle reste à effectuer. Les sections suivantes décrivent la situation et la décision initiales.

## Problème

Servo et Boa sont séparés du navigateur par des processus et des protocoles bornés. Leurs processus possèdent encore les droits OS de l’utilisateur. Une politique Web, un environnement nettoyé ou un watchdog ne retire pas ces droits après une compromission native.

Trois chemins démarrent actuellement des workers : `page_process.rs` pour Servo, `sessions.rs` pour Boa persistant et `scripts.rs` pour Boa ponctuel. Le parent interprète aussi l’inventaire HTML initial et décode les PNG de Servo. Le prochain lot doit traiter ces frontières avant d’étendre les méthodes réseau ou la persistance.

## Décision

Livrer d’abord un profil Linux x86_64 obligatoire combinant Landlock, seccomp et un bootstrap commun. La protection est choisie par la composition de l’application, indépendamment des profils Web Strict/Équilibré. Aucun document n’est envoyé avant confirmation du confinement et de la disponibilité du moteur.

Landlock restreint les lectures de contenu et écritures de fichiers ; seccomp réduit les appels système accessibles. Le profil de départ exige les droits et scopes retenus jusqu’à l’ABI Landlock 6, avec compatibilité obligatoire et application complète. Un noyau plus récent reste accepté si ces exigences sont effectivement appliquées. Ce choix devra être confirmé par les tests de compatibilité du premier incrément. [Documentation Landlock](https://docs.kernel.org/userspace-api/landlock.html), [compatibilité obligatoire de rust-landlock](https://landlock.io/rust-landlock/landlock/trait.Compatible.html).

Le bootstrap s’exécute avant création de threads, initialisation de moteur et lecture de contenu Web. Il ferme les descripteurs inattendus, applique les limites, `no_new_privs`, les règles de fichiers et le filtre système. Une création de thread ultérieure hérite des restrictions. Un filtre seccomp seul ne constitue pas la protection complète ; son contrôle d’architecture est obligatoire. [Documentation seccomp du noyau](https://docs.kernel.org/userspace-api/seccomp_filter.html).

Deux petites crates séparent les responsabilités :

- `genez-worker` : identités, protocole versionné, séquencement et messages de bootstrap, sans moteur ni appels OS.
- `genez-sandbox` : application des règles Linux derrière une API Rust sûre ; dépendances spécialisées plutôt que syscalls/BPF artisanaux dans les crates applicatives.

Le lanceur et la supervision restent dans `genez-infrastructure`. Le domaine et les cas d’usage ne dépendent pas du backend Linux. Les deux exécutables composent un lanceur partagé pour les trois chemins existants et le nouveau worker d’inventaire.

Le lot comprend également la sortie de l’interprétation HTML initiale du parent sur le chemin Servo, ainsi que le remplacement du PNG/base64 vivant par du RGBA borné dans un protocole binaire. Le parent conserve HTTP/TLS, politiques, supervision, validation de DTO et présentation. Les parseurs HTTP/URL/JSON et le moteur interne restent des surfaces explicitement distinctes.

## Choix écartés et limites

| Option | Décision et raison |
| --- | --- |
| Bubblewrap comme prérequis unique | Pas de dépendance obligatoire : ses namespaces sont refusés dans la session actuelle. Profil supplémentaire possible après détection effective, sans repli implicite. |
| Seccomp uniquement | Insuffisant pour exprimer la politique de fichiers. |
| Vérifier seulement les API JavaScript | Ne teste pas les capacités d’un moteur compromis ; les refus doivent être sondés par du code natif. |
| Installer les règles après `ServoActor::new` | Trop tard pour établir simplement l’héritage de tous les threads. |
| Faire le bootstrap dans `Command::pre_exec` | Évite de placer une logique Rust complexe après fork dans un parent multithread. Le worker démarre du code de confiance puis se restreint avant contenu. |
| Déplacer les politiques réseau dans Servo | Le courtier parent reste l’autorité et le seul accès HTTP des moteurs. |
| Copier le plafond RSS en `RLIMIT_AS` | Réservations virtuelles du JIT et mémoire résidente ont des portées différentes. |
| Activer une protection partielle silencieuse | Refus du démarrage lorsque les exigences ne sont pas satisfaites. |

Le profil Landlock/seccomp ne constitue pas une VM, ne cache pas toute métadonnée du système de fichiers et ne protège pas d’une faille du noyau. La fermeture préalable des descripteurs est indispensable : des droits déjà ouverts ne disparaissent pas simplement lors de l’application d’une politique. Les processus n’obtiennent aucune écriture persistante. Tout besoin futur de fichier temporaire exigera une capacité séparée, jamais une ouverture globale de `/tmp`.

Un message de bootstrap est le compte rendu opérationnel d’un binaire de confiance avant contenu ; ni nonce ni empreinte ne constituent une attestation cryptographique contre un binaire substitué. Le modèle suppose les exécutables, bibliothèques et règles de lancement intègres.

L’application actuelle ne change pas de garanties tant que le lot n’a pas passé ses critères de livraison. Aucun statut « confiné » ne doit être affiché sur la seule présence d’un processus séparé.

## Faisabilité constatée

Dans la session de conception : Landlock ABI 8 détectée ; refus de lecture Landlock et refus d’appel seccomp effectivement observés dans deux processus de sondage éphémères. Bubblewrap est installé mais sa création de namespaces échoue avec `EPERM`. La délégation cgroup mémoire n’est pas disponible ici. Ces sondes ne valident ni les filtres Servo/Boa ni leur intégration : leurs tests réels restent obligatoires.

Les dépendances candidates sont `landlock` et `seccompiler`. Leurs versions seront verrouillées au premier incrément après vérification de licence, maintenance, MSRV et tests. Le développement de seccompiler a rejoint le [monorepo rust-vmm](https://github.com/rust-vmm/rust-vmm/tree/main/seccompiler) ; l’ancien dépôt archivé ne doit pas servir de référence de maintenance.

Le [plan d’implémentation](../implementation/next-core-isolation.md) fixe les contrats, l’ordre des incréments et les critères d’acceptation.
