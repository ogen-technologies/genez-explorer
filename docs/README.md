# Documentation de genez-explorer

[Présentation](../README.md) · [English overview](../README.en.md) · [English installation and usage](guide.en.md)

## Découvrir le navigateur

| Objectif | Point de départ |
| --- | --- |
| Télécharger et lancer la v1.0.0 | [Paquet Ubuntu](guide.md#installer-le-paquet-ubuntu) ou [compilation depuis les sources](guide.md#préparer-la-machine) |
| Créer un profil, organiser les onglets et choisir une route | [Première session et raccourcis](guide.md#prendre-en-main-le-navigateur) |
| Changer de version ou de poste | [Sauvegarde des données](guide.md#sauvegarder-un-profil) |
| Diagnostiquer un échec au démarrage | [Dépannage](guide.md#dépannage) et [diagnostic de production](implementation/qualification.md#démarrer-et-vérifier-le-candidat) |
| Inspecter une page ou produire une capture | [Commandes de l’inspecteur](guide.md#inspecter-et-développer) |
| Comprendre les garanties et limites | [Protection des données](security.md), [compatibilité Web](engine.md) et [signalement privé](../SECURITY.md) |

## Suivre une requête dans le code

1. Le [bureau](../apps/genez-desktop/src/) et l’[inspecteur](../apps/genez-cli/src/) partagent le [lanceur](../crates/genez-infrastructure/src/worker_launcher.rs). Celui-ci traite les commandes des processus enfants avant l’initialisation de l’interface.
2. [L’application](../crates/genez-application/src/) gère les onglets et la navigation. Le [domaine](../crates/genez-domain/src/) définit les politiques. L’[architecture](architecture.md) décrit les interfaces et la répartition des responsabilités.
3. [Le parent](../crates/genez-infrastructure/src/) applique les décisions de réseau et de stockage. Suivez le [parcours de navigation](architecture.md#navigation-servo), les [connexions WebSocket](architecture.md#connexions-websocket) et le [stockage local](implementation/xgen-local-storage.md).
4. Le [moteur Servo](../engines/genez-servo/README.md) traite les pages dans un processus distinct. Les [contrats du moteur](implementation/browser-runtime.md) et la [décision sur le confinement](decisions/0001-worker-confinement.md) expliquent les frontières avec le parent.
5. Le [service de pages](../crates/genez-infrastructure/src/pages.rs) transmet les résultats et les surfaces à l’[interface native](implementation/native-ui.md). Voir aussi les [animations](animations.md), la [lecture multimédia](audio.md) et les [mesures de présentation](performance.md).

## Contribuer et publier

Le [guide de contribution](../CONTRIBUTING.md) réunit les commandes de test. La [validation](validation.md) recense les scénarios mesurés et la [feuille de route](roadmap.md) les travaux ouverts. La [procédure de publication](release.md) présente la vérification des sources, la [licence GPLv3](../LICENSE), les [notices des composants](../THIRD_PARTY.md) et la [qualification Linux](implementation/qualification.md). Le [journal des versions](../CHANGELOG.md) donne les changements à connaître avant une mise à niveau.
