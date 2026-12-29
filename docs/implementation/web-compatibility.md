# Connexion SoundCloud, recherche Spotify et profil Équilibré

## État des corrections du 26 décembre 2026

Les modifications sont dans les sources. Les essais ont utilisé des exécutables de développement temporaires avec le confinement de production et le rendu logiciel. Le paquet installé reste inchangé.

| Cas | Observation après modification |
| --- | --- |
| Standard et nouvel Équilibré | Les tests locaux de POST JSON interorigine avec prévol, cookies de session, stockage temporaire et refus CORS passent. Les réponses gzip et Zstandard composées de trois blocs sont lues jusqu’au dernier champ. |
| Masquage et retrait du cadre | Le cadre signale sa disparition puis sa réapparition. La page reste active après le retrait dans les deux modes natifs. |
| Lecture filtrée | 24 lectures sur 24 réussissent. Les deux lectures de 8,5 s terminent dans la fenêtre de contrôle de 11 s. Les cookies, le stockage par défaut et les POST restent bloqués. |
| SoundCloud | Sur Discover en Équilibré, le bouton de connexion ouvre un dialogue. Aucune saisie d’identifiants. Le lien entre l’incident initial et la panique reproduite localement reste à établir. |
| Spotify | Avant la correction de décompression, deux recherches produisent des réponses HTTP 200 avec un objet JSON interrompu à 65 350 et 65 304 caractères. Après correction, le processus de développement dépasse le délai de réponse JavaScript pendant l’essai sur le site. La recherche complète doit être revalidée avec le moteur optimisé. |

Le [test automatisé](../../engines/genez-servo/tests/web_compatibility_smoke.py) utilise deux serveurs temporaires sur la boucle locale et des réponses synthétiques. Les six cas ont réussi une fois. Le test exige un inspecteur et un moteur issus de la même construction avec confinement de production. L’option `--repeat 10` répète uniquement le test des 24 lectures.

```sh
GENEZ_SERVO_RENDERER=software python3 -B engines/genez-servo/tests/web_compatibility_smoke.py
```

La construction optimisée et la suite Rust complète ont été interrompues pour limiter la charge du disque. Le test de désactivation de l’historique avait échoué pendant cette suite. La condition de redémarrage du profil a ensuite été corrigée. Les derniers ajustements du code et les tests Rust supplémentaires restent à vérifier ensemble.

## Mesures initiales sur le paquet 1.0.0

Ubuntu 26.04, protocole 3 et politique 5. Dans les deux tableaux de référence ci-dessous, Équilibré désigne le mode désormais nommé **Lecture filtrée**.

| Parcours public | Standard dans Servo | Équilibré dans Servo |
| --- | --- | --- |
| SoundCloud | Le formulaire apparaît après « Sign in » sur l’accueil et sur Discover. Sur l’accueil, le champ prend le focus et le dialogue reste visible après redimensionnement. | Écran vide puis message « Oh no! » du site. Le formulaire n’est pas atteint. |
| Spotify | L’accueil et le formulaire de connexion s’affichent. La recherche générale annonce zéro résultat pour « jazz » et « mozart », y compris après Entrée pour « jazz ». | L’accueil reste vide pendant l’essai. Sur un chargement, 37 des 57 demandes au courtier sont refusées pour saturation. |
| Site de Rust | La mise en page et les polices sont chargées. | Des polices manquent. Sur un chargement, 93 des 110 demandes au courtier sont refusées pour saturation. |

Les essais ont utilisé des profils jetables, un trousseau isolé, une connexion directe et un affichage virtuel. Fenêtres de 1 340 × 840 et 1 024 × 710 pixels, rendu logiciel puis sélection automatique. La sélection automatique ne certifie pas l’utilisation d’un GPU donné. Les comptages dépendent du site, du cache, du réseau et de l’instrumentation. Aucun compte utilisé, aucun formulaire de connexion soumis, aucune lecture audio testée.

**Spotify en Standard.** Le texte saisi et le chemin de navigation sont corrects. Ouvrir directement la recherche générale de « jazz » reproduit l’échec. En revanche, [Artistes pour jazz](https://open.spotify.com/search/jazz/artists) et [Titres pour mozart](https://open.spotify.com/search/mozart/tracks) donnent des résultats. Une nouvelle saisie de « jazz » depuis Titres actualise la liste. « Browse podcasts » puis « Show all » ouvrent aussi des listes peuplées. La fenêtre temporaire [Qt WebEngine de Genez](../../apps/genez-desktop/webengine/window.py), testée séparément avec son profil en mémoire, renvoie des artistes, des titres et des playlists pour les deux recherches générales. Des POST y sont observés pendant les recherches. Les événements Servo confirment des tentatives vers le service de recherche, sans indiquer la méthode ni le statut HTTP final en Standard. Le diagnostic complémentaire a depuis mis en évidence une réponse incomplète lors du décodage JSON.

**SoundCloud en Standard.** Le plantage signalé au clic reste à reproduire sur le site. Le même écran d’erreur Genez a deux causes distinctes en laboratoire. Aucun élément ne relie encore le clic à l’une d’elles. Les [navigateurs pris en charge par SoundCloud](https://help.soundcloud.com/hc/en-us/articles/53057133964955-Technical-requirements) ne comprennent pas Servo. C’est une limite de prise en charge, sans valeur de diagnostic pour ce clic.

## Rejouer les cas locaux

Depuis la racine, lancer le [diagnostic des profils](../../scripts/diagnose_web_profiles.py) avec Python 3 et Pillow, puis ouvrir l’adresse affichée dans un profil de test. Utiliser le navigateur de bureau pour comparer les deux modes. L’inspecteur utilise Standard par défaut. Avec `--servo --protection`, les valeurs sont `standard`, `balanced`, `filtered` et `strict`.

```sh
python3 -B scripts/diagnose_web_profiles.py
```

Le script utilise deux ports temporaires sur la boucle locale et des données fictives. Il ne contacte aucun service externe. Ouvrir chaque rubrique séparément, puis changer le niveau de protection, enregistrer, relancer et reprendre la même adresse. Entrée dans le terminal arrête les serveurs. Le code 77 indique que les sockets locales sont interdites.

| Test | Standard 1.0.0 | Équilibré 1.0.0 |
| --- | --- | --- |
| GET local et GET interorigine autorisé par le serveur | Succès | Succès |
| GET interorigine sans autorisation CORS | Rejet | Rejet |
| POST local et POST JSON avec prévol CORS | Succès, la réponse JSON donne 3 | Rejet |
| Accès à localStorage et sessionStorage | Objets disponibles | SecurityError par défaut |
| Cookies annoncés et MediaSource | Disponibles | Désactivés |
| IndexedDB et EME | Absents | Absents |
| Fenêtre auxiliaire ouverte par clic | Renvoie null | Renvoie null |
| 24 GET simultanés de deux octets avec 120 ms de latence | 24 réussites | 9 réussites, 15 refus pour saturation |
| Deux GET simultanés de 8,5 s chacun, attendre 20 s | Deux réussites | Erreur d’exécution Servo après expiration de la seconde demande |
| Cadre, attendre « visible », masquer, patienter une seconde et retirer | Erreur d’exécution Servo | Les cadres sont interdits par la politique |

Les trois défaillances locales ont été reproduites en rendu logiciel et en mode Auto. Le bouton « Vérifier la page » doit encore afficher « Page active » après le retrait dans une version corrigée.

## Choix d’implémentation

### Stabilité des documents et des requêtes

Dans [IntersectionObserver](../../engines/genez-servo/vendor/servo-script/dom/intersectionobserver/intersectionobserver.rs), une boîte absente interrompt le calcul d’intersection pour cette mise à jour. L’observation peut reprendre lorsque le cadre redevient visible. Le moteur ne communique pas les dimensions de la racine implicite à une cible d’une autre origine et ignore alors les marges. La boucle qui reçoit le redimensionnement actualise le viewport visuel de l’iframe. La transmission du découpage entre boucles de script reste [à vérifier séparément](embedded-frames.md).

Le [moteur](../../engines/genez-servo/src/runtime.rs) garde 64 demandes au maximum et transmet au plus quatre requêtes simultanées. Il favorise les scripts et les styles en attente. L’échéance de 15 s commence au dépôt de la demande. Le [parent](../../crates/genez-infrastructure/src/page_process.rs) reçoit le temps restant, réserve 250 ms pour le retour et le [transport HTTP](../../crates/genez-infrastructure/src/http.rs) limite l’appel au temps disponible dans la limite de 12 s. À l’expiration ou à la fermeture, le moteur conserve au plus 128 couples onglet et identifiant pour écarter une seule réponse tardive attendue. Une réponse inconnue, en double ou visant un travail encore non transmis reste une erreur.

Le [groupe de travailleurs](../../crates/genez-infrastructure/src/broker_pool.rs) démarre à la première page filtrée. Quatre travailleurs se partagent les onglets à tour de rôle. La fermeture retire les demandes en attente de la génération. Le [courtier](../../crates/genez-infrastructure/src/page_broker.rs) réserve chaque saut sous verrou, libère le verrou pendant le réseau et comptabilise les octets décompressés avant transmission. Les plafonds restent de 2 Mio par ressource, 8 Mio par page et 128 sauts dont 64 par tranche de 30 secondes. Une page qui dépasse ces plafonds peut encore voir certaines ressources refusées.

### Recherche Spotify et connexion SoundCloud

Le [décodeur HTTP](../../engines/genez-servo/vendor/servo-net/decoder.rs) acceptait la fin du premier membre gzip ou de la première trame Zstandard comme fin du corps. Le test place une coupure au milieu d’un caractère UTF-8 à 64 Kio, puis vérifie la chaîne et le dernier champ. Cette régression est couverte localement. Le codage des réponses du site n’a pas été confirmé. Les essais de recherche anonymes n’ont conservé ni en-têtes, ni jetons, ni corps de réponse.

Pour vérifier Spotify, reprendre les recherches générales et par catégorie, y compris les changements rapides, le retour arrière, les fiches et les podcasts. Si le délai JavaScript persiste, mesurer séparément l’analyse du JSON et le temps de rendu avant toute modification du délai. La [lecture protégée](https://support.spotify.com/be-fr/article/web-player-help/) reste distincte. Cette version de Servo n’expose pas EME.

Pour SoundCloud, reprendre le parcours accueil et Discover avant et après chargement, avec fermeture du dialogue et changement d’onglet. Distinguer une erreur du site, une erreur JavaScript et une panique. La fenêtre auxiliaire reste une piste uniquement si le site en demande une. Aucun contournement de CORS ou de CSP, aucune ouverture automatique de fenêtre et aucune soumission de formulaire n’ont été ajoutés.

### Profils et migration

Le [domaine](../../crates/genez-domain/src/security.rs) conserve la valeur sérialisée `Balanced` pour Lecture filtrée et réserve `BalancedInteractive` au choix explicite du nouveau mode. Ce dernier active les formulaires, Fetch, les cadres, WebSocket et les médias natifs avec les cookies de session, le stockage temporaire, DNT et GPC par défaut. Les domaines bloqués et la règle HTTPS restent configurables. Le [service de site](../../crates/genez-infrastructure/src/site_service.rs) vérifie l’hôte avant l’ouverture d’une connexion directe ou routée. Les règles plus restrictives sur les méthodes ou les tiers restent dans Lecture filtrée et Strict. Verrouillé reste hors réseau.

L’[éditeur](../../apps/genez-desktop/src/security_view.rs) ignore une nouvelle sélection du mode actif, garde les domaines désactivés pendant le passage par Standard et les rétablit au retour. Il indique quand l’enregistrement effacera les cookies persistants du profil. Le changement de protection retire l’ancienne session. La suspension de l’historique conserve sa gestion séparée.

## Vérifications restantes et ressources

Rejouer les tests Rust et les essais sur les deux sites dans une version optimisée. Tester deux onglets concurrents, les fermetures sous charge et les routes indisponibles. Utiliser une seule construction à la fois, un seul répertoire par espace de travail, une seule tâche Cargo et une priorité basse. Surveiller la pression des entrées-sorties pendant les compilations, y compris quand la mémoire disponible reste élevée. Ne pas exécuter de suite complète pendant la compilation du moteur.
