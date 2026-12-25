# Signaler un problème de sécurité

Pour `genez-explorer` 1.0.x, utilisez le bouton **Report a vulnerability** dans [Security → Advisories](https://github.com/ogensec/genez-explorer/security/advisories) s’il est disponible. Si le [signalement privé GitHub](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/report-privately) est désactivé, demandez uniquement un canal de contact privé dans une issue. Gardez les détails confidentiels.

Indiquez en privé la version, la distribution et le noyau, le mode de protection, l’impact observé et un scénario local minimal à données fictives. Retirez les adresses personnelles, chemins, noms de domaines internes, paramètres d’URL et en-têtes d’authentification.

Ne joignez jamais de coffre, fichier `vault.key`, trousseau, phrase secrète, schéma, cookie, secret de proxy, sauvegarde, rapport de qualification brut ou fichier `.xgen`. Si le diagnostic bloque la navigation, conservez la protection et consultez le [guide](docs/guide.md#dépannage).

Le [modèle de sécurité](docs/security.md) décrit les limites du confinement et des profils. La [qualification](docs/implementation/qualification.md) distingue les contrôles automatisés de la revue indépendante.

## Reporting in English

Use **Report a vulnerability** in [Security → Advisories](https://github.com/ogensec/genez-explorer/security/advisories) when enabled. Otherwise, request a private contact in an issue without disclosing details. Privately send the version, OS, kernel, protection mode, impact and minimal steps using synthetic data. Never include a real profile, vault key, keyring, passphrase, unlock pattern, proxy credentials, cookies, private URLs or raw logs.
