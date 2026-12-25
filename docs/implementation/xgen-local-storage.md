# Stockage local XGEN

Genez utilise le cœur Rust de **Gen Cypher 7.0.0**, appelé XGEN v7 dans le navigateur. Les numéros du paquet et du protocole évoluent séparément. Le format de fichier reste **XGF3**, la version symétrique reste **3** et la suite de chiffrement passe à **`0x0309`**. Le [module de stockage](../../crates/genez-infrastructure/src/xgen.rs) vérifie ces identifiants à la compilation et utilise l’API `FileCipher` en mode XGF3 explicite. Les écritures emploient des blocs de 2 Kio et le contexte statique `genez:local-store:xgen7:v1`.

La [copie native de Gen Cypher](../../gen-cypher/README.md) indique la provenance des sources, les modules retenus et les vecteurs de vérification. La dépendance est verrouillée à `=7.0.0` dans le [manifeste de l’infrastructure](../../crates/genez-infrastructure/Cargo.toml). Les clés du coffre restent dans le processus hôte. Les protocoles TLS, WebCrypto et les échanges des sites restent indépendants de ce stockage.

## Clés et fichiers

La racine des données est `$XDG_DATA_HOME/genez`, ou `$HOME/.local/share/genez`. [AppDataVault](../../crates/genez-infrastructure/src/local_vault.rs) protège une clé d’installation aléatoire de 64 octets. Les répertoires privés sont en mode 0700 et les fichiers privés en 0600. Les liens symboliques et fichiers liés sont refusés. Un remplacement utilise un temporaire privé synchronisé puis renommé atomiquement, suivi de la synchronisation du répertoire.

**Le trousseau Secret Service et les fichiers Genez sont tous deux nécessaires.** L’[adaptateur](../../crates/genez-infrastructure/src/keyring.rs) appelle [`/usr/bin/secret-tool`](https://manpages.ubuntu.com/manpages/noble/man1/secret-tool.1.html) avec les attributs publics `application=genez-explorer` et `vault-id` (128 bits aléatoires affichés en hexadécimal). Il transmet une clé d’enveloppement indépendante de 64 octets en base64 par tubes privés. Les arguments, l’environnement et les diagnostics ne contiennent pas cette clé. Une opération au trousseau attend au maximum 60 secondes. Les lectures suivantes utilisent la clé d’installation en mémoire et vérifient que le fichier sur disque correspond toujours à l’enveloppe ouverte.

**Migration au premier accès.** Fermez les anciennes instances et [sauvegardez les données](../guide.md#sauvegarder-un-profil). Sous le verrou du catalogue, Genez authentifie le catalogue XGEN existant avec l’ancienne clé brute de 64 octets. Il crée ensuite une enveloppe XGEN v7 sous une nouvelle clé du trousseau, relit cette clé via Secret Service et vérifie que le déchiffrement rend la clé d’installation originale. Le remplacement de `vault.key` précède la mise à jour de `vault.info`. Une interruption entre les deux écritures permet de terminer la migration au prochain accès. Un ancien marqueur avec une enveloppe valide est accepté. Le marqueur v2 interdit de réimporter une clé brute.

Une erreur du trousseau bloque l’ouverture sans repli en clair. Le compte Ubuntu et les processus qui peuvent utiliser son trousseau déverrouillé font partie du périmètre de confiance. La clé d’installation reste en mémoire jusqu’à la fermeture du coffre. Une restauration nécessite la même entrée de trousseau, même en présence d’une phrase de profil. Cette intégration ne nécessite aucun matériel spécialisé.

Chaque profil reçoit sa propre clé de données aléatoire (**DEK de 64 octets**). Les clés du catalogue, de l’apparence, des enveloppes de clés et des sessions sont séparées par contexte HKDF-SHA3-512. L’AAD lie les enveloppes au type d’objet, à sa version et, pour les données de profil, à son identifiant. Une enveloppe de session ne devient donc pas un document de profil valide par simple déplacement.

| Objet | Emplacement | Protection |
| --- | --- | --- |
| Clé d’installation | `vault.key` | Préfixe `GENEZ-KEYRING-2` terminé par un octet nul, identifiant brut de 16 octets et enveloppe XGF3. Le préfixe et l’identifiant sont authentifiés. |
| Clé d’enveloppement | Secret Service | 64 octets aléatoires sous le libellé `Genez Explorer - coffre local`. |
| Marqueur d’installation | `vault.info` | Version et présence attendue du catalogue. Ce marqueur non secret empêche la réinitialisation silencieuse après perte de la clé ou du catalogue. |
| Catalogue et clés enveloppées | `profiles.xgen` | XGF3 avec une clé dérivée du coffre. |
| Nom, réglages et identité d’un profil | Document interne à `profiles.xgen` | XGF3 sous sa DEK ; un profil verrouillé expose un libellé générique au lanceur. |
| Adresses restaurables | `profiles/<id>/session.xgen` | XGF3 avec une clé dérivée de la DEK du profil et un contexte de session distinct. |
| Cookies persistants | `profiles/<id>/cookies.xgen` | XGF3 avec une clé dérivée de la DEK et un contexte dédié au profil. |
| Demande d’effacement | `reset.request` | Intention authentifiée avec la clé d’installation et un contexte propre à la réinitialisation. |
| Palette globale | `$XDG_CONFIG_HOME/genez/appearance.xgen`, ou `$HOME/.config/genez/appearance.xgen` | XGF3 avec une clé dérivée de la clé d’installation, indépendante du secret personnel. |

Les noms de fichiers, tailles et dates restent visibles au système de fichiers. Les fichiers de verrouillage coordonnent les instances ; ce ne sont pas des secrets chiffrés. La palette reste accessible avant le déverrouillage d’un profil, puisqu’elle appartient à l’application.

Le coffre peut servir à la palette avant la création du catalogue. Genez ajoute la ligne `catalog` à `vault.info` après création ou lecture authentifiée du catalogue. Si le catalogue attendu disparaît, l’ouverture s’arrête même en présence d’un ancien `profiles.json`. Avant ce marquage, les documents de profils orphelins empêchent également la création d’un catalogue vide. Cette vérification protège des pertes accidentelles. Elle ne détecte pas la restauration d’une ancienne copie complète du coffre.

## Protection facultative du profil

Le mode initial `ProfileProtection::Device` conserve la DEK enveloppée sous une clé dérivée de la clé d’installation. Une phrase secrète ou un schéma remplace cette enveloppe. **Il ne reste aucune copie de la DEK déverrouillable avec la seule clé d’installation dans le catalogue actif.** La DEK reste identique lors d’un changement de protection, ce qui préserve les sessions, les favoris et les cookies existants. Une sauvegarde antérieure au changement conserve sa protection d’origine.

### Phrase secrète

`ProfileProtection::Passphrase` utilise une phrase de 15 à 256 caractères Unicode après normalisation NFC. La casse et les espaces sont conservés. Une chaîne entièrement blanche et les caractères de contrôle sont refusés. Le minimum de 15 caractères est un choix de produit inspiré des [recommandations du NIST sur les mots de passe](https://pages.nist.gov/800-63-4/sp800-63b.html#passwordver). Il ne constitue pas une certification du coffre local.

L’entrée UTF-8 normalisée passe dans Argon2id v0x13 avec un sel aléatoire de 32 octets, 64 Mio de mémoire, 3 passes et 4 voies. La sortie de 64 octets enveloppe la DEK via XGEN v7. Le coût mémoire, les passes et le parallélisme reprennent la seconde recommandation de la [RFC 9106, section 4](https://www.rfc-editor.org/rfc/rfc9106.html#section-4). Le sel et la sortie sont plus longs dans Genez. L’enveloppe de version 2 authentifie les paramètres, le sel et un contexte dédié au profil et à la phrase. La version, les bornes et les paramètres sont contrôlés avant l’allocation de la mémoire Argon2. Le lecteur ne tente jamais la dérivation du schéma lors d’une saisie de phrase.

### Schéma

Le secret est une séquence ordonnée de **6 à 16 indices distincts**, compris entre 0 et 15, sur une grille 4×4. Les points traversés par un segment sont inclus. Les coordonnées en pixels, durées et fréquences d’échantillonnage ne constituent pas le secret. La définition et la modification exigent deux saisies identiques. La migration conserve les indices, le sel, la dérivation et les paramètres de `PatternWrap`. Elle remplace la clé enveloppée par son chiffrement v7.

Le champ authentifié **`pattern_input`** versionne séparément la conversion du geste en indices :

| Mode | Interprétation |
| --- | --- |
| `legacy_pixels` | Rayon historique fixe de 16 points d’interface ; valeur retenue si le champ est absent d’un ancien profil. |
| `normalized_grid` | Tolérance proportionnelle au pas de la grille, pour conserver les mêmes indices à différentes tailles ; mode des nouveaux schémas. |

Ce champ figure dans l’entrée du catalogue chiffré et dans le document chiffré du profil ; leur cohérence est vérifiée. Le profil verrouillé transmet déjà ce mode à la saisie, avant toute dérivation. Le lecteur ne tente donc **qu’une interprétation et un déverrouillage**, sans seconde tentative KDF ni promotion implicite d’un ancien mode. Une modification ordinaire des réglages ne peut pas changer ce champ : définir ou remplacer explicitement le schéma réenregistre ensemble le document et son mode. Les schémas historiques conservent leur comportement de saisie, y compris la dépendance du rayon fixe à la taille de leur grille.

**Le tracé est visible par défaut pendant la saisie.** Le lanceur indique « Relâchez pour valider » dès que le geste continu atteint six points. Le relâchement dans la grille inclut le dernier segment puis transmet le schéma une seule fois au service de déverrouillage, même si le tracé est masqué. Cette règle vaut aussi pour le schéma d’effacement global. La saisie point par point, le clavier, le panneau Profils et la configuration conservent une validation par bouton.

Les cibles clavier mesurent au moins 44 points. Les segments sont limités à la grille visible. Une sortie de grille interrompt la capture et empêche la validation automatique, même si le pointeur revient. Échap, une perte de focus, une annulation tactile ou une couche étrangère annulent la saisie.

La sélection et les liaisons sont peintes directement depuis les indices détenus par le composant, sans état de sélection dans les caches d’animation egui. Seul le survol dispose d’une transition courte, supprimée en mode performance ou mouvement réduit. **Les écrans de saisie de profil sont exclus des snapshots décoratifs de fermeture**, y compris la frame qui vient de transférer ou d’effacer le secret : leur sensibilité est relevée avant et après le rendu. Ce mécanisme évite la réapparition du tracé dans un fondu sortant ; il ne protège pas d’une capture d’écran prise pendant son affichage.

La dérivation du schéma conserve les quatre étapes du format historique.

1. SHA3-512 encode le domaine, le contexte de profil, la séquence et ses transitions dirigées.
2. Chaque transition dérive le prochain état par HKDF-SHA3-512 à partir de l’état précédent, d’un **sel aléatoire de 32 octets**, du contexte et de l’indice de transition.
3. **Argon2id v0x13**, avec **64 Mio**, **3 passes**, **1 lane**, produit une clé de 64 octets.
4. Cette clé enveloppe la DEK avec XGEN v7 dans un fichier XGF3. Les paramètres, le sel et le contexte sont authentifiés avec l’enveloppe.

L’enveloppe du schéma conserve la version 1 et une voie Argon2id pour relire les profils existants. Comme pour la phrase secrète, Genez impose les paramètres avant toute allocation coûteuse.

Le préhachage, les transitions et HKDF **n’ajoutent pas d’entropie au geste**. Un schéma prévisible ou court peut être retrouvé par essais hors ligne ; Argon2id augmente le coût de chaque essai, sans transformer le schéma en clé aléatoire. Le délai progressif des erreurs dans le service limite seulement les essais via cette instance de l’application ; il ne limite pas un attaquant travaillant sur une copie des fichiers.

## Second schéma facultatif

Le catalogue chiffré contient une enveloppe aléatoire dédiée au schéma d’effacement. Elle ne contient aucune clé de profil. L’activation, le remplacement et le retrait exigent une preuve valide pour chaque profil protégé, phrase ou tracé, sous verrou sur le catalogue courant. Le tracé doit différer de tous les schémas principaux. Il faut désactiver l’effacement global avant de supprimer ou remplacer le dernier schéma principal. Une saisie de phrase ne peut jamais déclencher l’effacement.

Seule une grille de déverrouillage peut déclencher `UnlockOutcome::Reset`. Le service écrit la demande authentifiée avant d’abandonner les sauvegardes en attente. Les instances ferment leurs pages et libèrent leur verrou partagé. Le processus qui a validé le geste redémarre le même exécutable. Avant toute ouverture de profil, `Installation::enter` prend le verrou exclusif, vérifie la demande et supprime les fichiers identifiés de Genez. Après suppression durable de `vault.key`, il demande au trousseau de retirer l’entrée correspondante, puis retire la demande. Une interruption ou un refus du trousseau peut laisser une ancienne entrée orpheline. L’effacement ne touche ni les fichiers inconnus ni les exports personnels.

Les routes et leurs secrets restent dans le document chiffré du profil. La session ne contient que les éventuelles références de routes. Le fichier de cookies est indépendant de la restauration et de l’historique. Il exclut les cookies de session et est supprimé lorsque la conservation est désactivée.

## États et frontières d’exécution

[ProfileStore](../../crates/genez-application/src/profiles.rs) expose `submit_unlock`, `configure_reset`, `unlock_profile`, `protect_profile` et `forget_unlocked_profiles`. Le bureau envoie `Command::Unlock { id, secret }` et `Command::Protect { profile, default, secret }` au [service de profils](../../apps/genez-desktop/src/profile_service.rs). Les dérivations et les écritures des profils restent sur le fil de persistance. `Some(secret)` définit ou remplace la protection. `None` la retire sur un profil déverrouillé.

La création d’une protection demande deux saisies concordantes. Le lanceur rend les réglages et le lancement accessibles après déverrouillage. Le verrouillage après inactivité utilise cinq minutes par défaut à l’activation de la protection. Un profil déjà protégé conserve son délai enregistré. La fenêtre retient le délai actif le plus court des profils ouverts, y compris dans le lanceur. Sous Linux, la veille compte dans le délai. La fermeture des pages et la libération des clés précèdent le rechargement du catalogue verrouillé.

`ProfileSecret` ne permet ni clonage ni sérialisation. Son affichage de débogage est opaque. Le tampon est effacé à sa destruction. Le champ de phrase présente uniquement des puces au rendu et à l’historique d’annulation du widget. Les secrets passent au service par transfert de propriété ou sont abandonnés en cas d’annulation, de fermeture ou de changement de profil. Les états intermédiaires de dérivation et la mémoire de travail Argon2 utilisent des gardes d’effacement. Le presse-papiers, les événements clavier du système et toutes les copies en mémoire virtuelle échappent à ces garanties.

Après cinq minutes d’inactivité, le lanceur et les réglages effacent les saisies en cours, y compris les premières confirmations et les preuves de l’effacement global. Le délai des saisies est indépendant du verrouillage des profils. Un échec de vérification impose au profil concerné une attente de 1, 2, 4, 8, 16 puis 32 secondes au maximum. Le déverrouillage et la configuration de l’effacement partagent ce compteur en mémoire dans la même instance. Une vérification réussie le réinitialise. Il ne limite pas les essais hors ligne.

À chaque relecture du catalogue, le cache associe la clé d’un profil à son enveloppe authentifiée. Si une autre instance change la protection, Genez écarte la clé en cache devenue obsolète. Une erreur de lecture d’un autre document ou d’effacement des anciennes données après un changement de protection ne conserve aucune nouvelle autorisation. Une sauvegarde réutilise les documents chiffrés inchangés. Un lancement sans modification des réglages ne provoque aucune réécriture du catalogue.

## Passage de XGEN v3 à XGEN v7

Avant le premier démarrage avec la nouvelle version, fermer les anciennes instances. Pour permettre un retour à l’ancien exécutable, conserver une sauvegarde privée du répertoire de données complet, y compris `vault.key`, ainsi que de la palette située dans le répertoire de configuration. L’ancien exécutable ne lit pas la suite `0x0309`. La compilation et les tests n’ouvrent aucun profil réel.

Le [lecteur v3](../../gen-cypher/migration/src/lib.rs) accepte uniquement les anciennes enveloppes Genez de suite `0x0301`, avec le contexte statique `genez:local-store:xgen3:v1`. Le préfixe de huit octets sert à choisir le lecteur. Celui-ci vérifie le contexte, le manifeste, les enregistrements et la fin du fichier avant de rendre le contenu. Une erreur d’authentification interrompt l’opération sans essai d’une autre suite.

1. Au chargement, la [migration](../../crates/genez-infrastructure/src/profile_migration.rs) authentifie le catalogue v3 sous le verrou du catalogue puis acquiert les verrous des profils. Elle vérifie les clés enveloppées, les documents et les sessions des profils déverrouillables sur cet appareil. Chaque remplacement est chiffré puis déchiffré avec la v7 et comparé à l’original en mémoire.
2. Pour un profil protégé, le catalogue v7 conserve l’enveloppe et le document v3 sous la mention authentifiée `pattern_v3`. La session reste en place. Au premier déverrouillage réussi, Genez utilise une seule dérivation Argon2id pour ouvrir puis réenvelopper la DEK. Il vérifie également le document, son identité, le mode de saisie et la session avant de valider la conversion. Un échec laisse le profil verrouillé.
3. Chaque fichier est remplacé atomiquement. Les sessions sont installées avant le catalogue. En cas d’interruption entre deux remplacements, la DEK initiale permet de vérifier une session déjà convertie lors de la reprise. Après validation du catalogue, une entrée à jour refuse les sessions v3.
4. La [palette](../../apps/genez-desktop/src/appearance_store.rs) est convertie indépendamment au chargement. Genez vérifie les couleurs et authentifie le fichier temporaire v7 avant le renommage.

Les sauvegardes contenant des données v3 restent sensibles. Le format ne possède pas de compteur externe garantissant la fraîcheur d’une sauvegarde restaurée dans son intégralité.

## Migration des anciennes données JSON

Les premières versions conservaient `profiles.json`, `session.json` et `appearance.json` en clair. Genez valide ces documents, les importe directement en v7 puis authentifie les fichiers installés avant de retirer les originaux correspondants. En présence d’une enveloppe chiffrée, une erreur d’authentification empêche le recours au JSON. Une interruption peut laisser un original à nettoyer. Le retrait d’un fichier n’assure pas son effacement physique sur SSD, dans les journaux du système ou dans des sauvegardes.

Un coffre endommagé ou une entrée du trousseau manquante bloque l’ouverture. **Aucune réinitialisation ne récupère les données après la perte du trousseau, de `vault.key` ou du secret personnel.** Les sauvegardes plus anciennes peuvent contenir une clé brute ou une ancienne enveloppe. Protégez-les séparément.

## Validation

Les [tests de migration](../../crates/genez-infrastructure/src/profile_migration_tests.rs) utilisent des enveloppes produites par le navigateur v3 à partir de clés et de profils fictifs. Ils vérifient la reprise, l’intégrité des sessions, les verrous, le déverrouillage différé et la perte de clé. Les tests de l’apparence utilisent un ancien fichier distinct et un coffre temporaire. Les [tests du stockage](../../crates/genez-infrastructure/src/profile_encryption_tests.rs) couvrent aussi les changements de protection entre instances et la conservation des documents inchangés.

Les [tests du coffre](../../crates/genez-infrastructure/src/local_vault_tests.rs) couvrent le refus du trousseau, une clé erronée, les écritures interrompues et la réinitialisation. Pour vérifier aussi la persistance entre deux sessions réelles, installez `dbus-daemon`, `gnome-keyring` et `libsecret-tools`, puis exécutez cette commande depuis la racine. Le test démarre deux bus D-Bus privés avec un répertoire personnel temporaire et un trousseau de test.

```sh
cargo test --locked -p genez-infrastructure --lib -- --ignored --exact local_vault::tests::isolated_secret_service_roundtrip
```
