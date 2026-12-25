# Interface native Genez — Minimal Desktop

Genez adopte le langage UIX avec une composition de navigateur desktop : Graphite très sombre, DM Sans pour le texte et Manrope pour les titres, capsules pour les actions textuelles et cercles pour les actions à icône. La vidéo locale de référence (55,9 s) et les guides ont été analysés dans le [relevé durable](../design-system-reference.json), avec une [planche horodatée](../validation/uix-reference-video.png). Le dock et les interactions métier de l’application P2P ne sont pas repris.

Le contenu du site commence sous **66 points** de commandes. La première rangée de 34 points accueille les onglets ou les outils, puis vient la barre de navigation de 32 points. Cette hauteur entière maintient la correspondance entre le dessin de la page et ses coordonnées de clic. Le rail des outils réserve 56 points à gauche. Les onglets, leurs fermetures et les contrôles de fenêtre ont des cibles distinctes sans recouvrement. Le site conserve ses pixels, sans police ni thème injectés.

Les petits contrôles utilisent une transition de 160 ms ; les modules entrent en 380 ms, les popovers en 360 ms, et tous sortent en 220 ms. En mode Haut, la surface du rail s’étend de façon réversible avec le module. En mode latéral, ce même module apparaît sous son bouton, dans les limites de la page. L’intention est exécutée immédiatement. Le geste qui ferme un panneau reste consommé ; dès la frame suivante, sa représentation sortante est purement décorative et ne bloque plus la page ni les contrôles natifs. Le titre reçoit un focus de lecture nommé ; Tab rejoint les actions et Échap rend le focus au déclencheur. Les confirmations disparaissent en trois secondes, les erreurs restent consultables.

Les modules prélèvent le fond dans la dernière image présentée. Le chemin logiciel réduit et floute la région visible. Le chemin GPU réutilise la surface importée, sans relire ses pixels côté CPU. Le **mode performance** remplace ce verre par une surface opaque et retire les ombres ; **Réduire les animations** conserve les états finaux. Ces deux préférences appartiennent au contexte de fenêtre et survivent à une relance de profil dans cette fenêtre. La palette Graphite est la valeur initiale ; ses 26 rôles sont modifiables dans **Profils et paramètres → Affichage** et sauvegardés globalement pour les profils. Les réglages d’apparence ne changent pas la protection de navigation ni les styles des sites.

Les sources nécessaires résident dans `apps/genez-desktop/assets/design-system` : polices locales originales et instances TTF de poids 400/600, licences OFL/ISC, icônes de référence et tokens. `scripts/prepare-design-fonts.py` reconstruit les TTF hors ligne ; `scripts/verify-design-system.py` vérifie leurs empreintes et l’absence de dépendance de production au dossier temporaire. L’application ne requiert ni Vue, ni SCSS, ni la vidéo ni le dossier `uix` au démarrage ou à la compilation. Les fontes sont enregistrées une seule fois par contexte, avec fallback et une vraie famille monospace pour les données techniques. Les sources, licences et commandes de maintenance sont décrites dans [le catalogue des actifs](../../apps/genez-desktop/assets/README.md).

La recette est native desktop : fenêtre principale à partir de 900×620 points, sélecteur à partir de 340 × 560, tests en HiDPI jusqu’à 200 %. Les prescriptions mobiles de 320 px servent au langage de composants ; elles ne transforment pas Genez en application mobile. La galerie livrée et ses captures ont été examinées ; son exécution Chromium interactive était bloquée par les restrictions de sockets de l’environnement. Les tests propres au navigateur restent la preuve de son intégration.

Le lanceur de profils utilise un chrome personnalisé **sans barre système**, dès le premier lancement et lors du retour au sélecteur pour relancer un profil. Sa fenêtre possède des coins transparents de **18 points**, ramenés à zéro en mode agrandi ou plein écran. La surface native est créée avec alpha ; le nettoyage transparent et le fond Graphite arrondi préservent les coins au lieu de les remplir avec un rectangle décoratif. Le navigateur retrouve un fond opaque après lancement. Les commandes intégrées Réduire, Agrandir/restaurer et Fermer disposent de cibles de **44 points** ; la zone de titre déclenche le déplacement natif et les bords conservent le redimensionnement natif.

Le sélecteur de profils, le déverrouillage et la page d’accueil affichent le symbole centré au-dessus du nom **Genez**. Le sélecteur place le bloc avant **« Bonjour »**. Dans une fenêtre de déverrouillage basse, le symbole tient dans la barre de titre et le nom passe sous les commandes de fenêtre. La grille de saisie, son aide et les boutons restent accessibles. La création et les paramètres conservent une signature horizontale compacte de **100 × 24 points**. Dans un onglet vide, le bloc est centré sur la zone de contenu, dans l’axe du champ de recherche.

Le parcours initial est une liste de profils avec nom, état de verrouillage et indication du profil par défaut. Chaque ligne centre un bloc nom/statut selon leurs hauteurs typographiques mesurées ; des réserves fixes séparent le texte du symbole et de la coche. Un nom long utilise une ellipse et conserve sa valeur complète en infobulle et dans le libellé accessible. La sélection ne déclenche aucun défilement par glissement : molette, pavé tactile et barre de défilement restent disponibles, sans déplacer la liste lors d’un clic sur un profil. **Créer un profil** et **Paramètres du profil** ouvrent des écrans distincts ; **Démarrer** ouvre explicitement le profil sélectionné. Un profil protégé propose **Déverrouiller**, qui ouvre un écran nommé pour ce profil avec sa grille et ses actions fixes. Le succès ramène à la sélection, sans lancement automatique. Retour efface un tracé ou annule les modifications du profil avant de rejoindre la liste. Les réglages d'apparence globaux gardent leur propre validation et sauvegarde existantes.

Pendant l'ouverture d'un profil, la liste est remplacée par un spinner de 28 points
et son texte, centrés comme un seul groupe dans le même viewport. Cette zone
est réservée entièrement pour garder le pied d'actions en place et reste
indépendante du défilement de la liste. Le statut garde son contraste ; les
actions de profil sont désactivées, les commandes de fenêtre restent utilisables.

Les vérifications et captures finales sont consignées dans [la validation](../validation.md).

## Composition et frontières

Les fichiers sont dans `apps/genez-desktop/src/`.

| Module | Responsabilité |
| --- | --- |
| `app/shortcuts.rs` | Raccourcis natifs, accès direct aux onglets et commandes de navigation communes au clavier, à la souris et à la barre d’outils. |
| `app.rs` | État de présentation, panneaux transitoires, raccourcis, favoris et visites en mémoire ; transmet les intentions au contrôleur `Browser`. |
| `shell.rs` | Contrôles de fenêtre, adresse et panneaux. Une même table décrit les destinations du rail, de la barre d’outils et du menu. |
| `shell/layout.rs` | Sélecteur de position, espace réservé au site, colonne redimensionnable, barre d’outils et positionnement des panneaux. |
| `shell/tabs/` | Liste visible, défilement, dessin, glisser-déposer, menus et édition des groupes. |
| `window_chrome.rs` | Propriété du geste de redimensionnement natif, détection des bords/coins, curseur et exclusion temporaire des entrées de page et du chrome. |
| `privacy_view.rs` | Présentation de l’origine consultée ou demandée et des informations de confidentialité effectivement disponibles. |
| `home_view.rs` | Accueil, recherche locale et raccourcis. Émet des `HomeAction` vers le contrôleur. |
| `home_view/horizon.rs` | Dessine le fond vectoriel et conserve uniquement le maillage courant. |
| `theme.rs`, `appearance.rs`, `appearance_store.rs` | Palette, langue de l’interface et enregistrement des préférences communes aux profils. |
| `i18n.rs`, `i18n/` | Langue active de la fenêtre, libellés natifs et messages des services. |
| `startup/saving.rs` | Écran d’enregistrement et actions de reprise en cas d’échec. |
| `glass.rs` | Échantillonnage et flou de la seule région recouverte à partir des pixels de page CPU déjà disponibles. |
| `widgets.rs` | Icônes vectorielles, boutons, focus et navigation réutilisables. |
| `branding.rs` | PNG dérivés du SVG fourni, décodage CPU partagé, texture par contexte egui et icône native de fenêtre. |
| `main.rs` | Point d’entrée et fenêtre native. |
| `startup.rs` | Lanceur de profils sans barre système, en-tête « Bonjour », commandes de fenêtre intégrées et retour au lanceur lors d’une relance. |
| `pattern_ui.rs` | Schéma 4×4 visible pendant la saisie, sélection canonique des points, confirmation et transfert du secret au worker de persistance. |
| `preview.rs` | Export CPU des véritables primitives et textures egui en PNG, sans serveur d’affichage. |
| `browser_view.rs`, `live_renderer.rs` | Présentation des frames du moteur et transmission des interactions en coordonnées CSS. |

Le moteur Servo, SpiderMonkey, WebRender, les ports applicatifs, l’IPC et le backend multimédia restent inchangés par cette refonte. Les commandes privilégiées du navigateur ne sont pas injectées dans les documents Web. Analyse, sécurité et paramètres sont des modules natifs flottants ouverts explicitement, sans remplacer la page active.

## Design system

| Token initial | Valeur par défaut |
| --- | --- |
| Fond `BG` | `#030609` |
| Barre de navigation `TOOLBAR` | `#0C1117` |
| Panneau `PANEL` | `#151B22` |
| Surface `CARD` | `#1B232B` |
| Champ `INPUT` | `#080D12` |
| Texte `TEXT` | `#EDF4F2` |
| Secondaire `MUTED` | `#A0B2B1` |
| Inactif `DISABLED` | `#798F8F` |
| Accent `ACCENT` | `#B8CFD4` |
| Accent discret `ACCENT_SOFT` | `#212B30`, sélection de navigation |
| Sélection de texte `SELECTION` | `#32454C` |
| Survol `HOVER` | `#293138` |
| Appui / contrôle ouvert `ACTIVE` | `#323D45` |
| Séparation `BORDER` / `BORDER_SUBTLE` | `#353B41` / `#242A30` |
| Activité `LIVE` | `#7EE6AA` |
| Erreur `RED` / `ERROR_BG` / `ERROR_BORDER` | `#FFAB9E` / `#30201F` / `#6B3B35` |
| Danger `DANGER` / avertissement `AMBER` | `#E95059` / `#E7C586` |
| Rayons | Petit 6 ; champ 14 ; panneau 24 ; dialogue 28 points |
| Icônes courantes | 20 points ; trait 1,8 point |
| Zones de commande | Navigation 27,6 points, onglets horizontaux 30, onglets latéraux 35,2, rail et panneaux 44, actions principales 52 |
| Transitions | Contrôles 160 ; contenu 260 ; module entrée 380 ; popover entrée 360 ; sortie 220 ms |

Les appellations historiques `CYAN`, `MINT` et `MINT_DARK` définissent les valeurs initiales d’accent, d’activité et de sélection de navigation. Les composants lisent la palette du contexte pour dessiner leurs rôles distincts : l’activité, les erreurs et les avertissements sont réglables indépendamment de l’accent. Une ombre courte sépare les groupes flottants, retirée en mode performance. L’accent indique une action ou une sélection, sans remplir le chrome de couleur.

Les rôles `selection`, `rail_selected` et `rail_selected_text` séparent la sélection de texte, le fond de navigation sélectionné et son icône. L’onglet actif utilise `hover` ; les onglets inactifs gardent `background` au repos et prennent `card` au survol. Les actions génériques utilisent `text` au survol ou au focus ; le module actif conserve son icône en `rail_selected_text`. Les menus et popovers lisent la même palette contextuelle, notamment `panel`, `pressed` et `accent`.

Le thème embarque DM Sans en poids 400 pour le corps et 600 pour les libellés forts, ainsi que Manrope 600 pour les titres. Les sous-ensembles latin et latin étendu sont fournis ; les familles de repli egui restent disponibles pour les autres glyphes. Les identifiants techniques utilisent une vraie famille monospace. Les instances TTF sont livrées avec le produit : aucune conversion ni aucun téléchargement de police n’est nécessaire à sa compilation ou à son lancement. Lato n’est plus chargé.

Le [manifeste de marque](../../apps/genez-desktop/assets/brand/manifest.json) identifie les originaux noirs et blancs de la collection `GENEZ-Capitales`. Les SVG de chaque paire partagent leurs tracés. La préparation produit deux masques de couverture de **384 × 384** pour le symbole et **800 × 192** pour le lettrage autonome. La signature horizontale sert de référence pour l’en-tête compact des éditeurs de profil. L’icône de fenêtre utilise directement les PNG de 128 pixels fournis, en RGBA non prémultiplié.

Le module [`branding.rs`](../../apps/genez-desktop/src/branding.rs) décode les masques à la première utilisation. Le rendu adapte chaque texture aux pixels physiques et garde les quatre dernières tailles par dessin. La luminance de la surface détermine la couleur de la marque. La teinte change sans recréer la texture. Le symbole occupe **30,6 points** dans le bouton d’accueil et **18 points** dans l’onglet d’accueil. Les indicateurs réseau et de chargement restent prioritaires. Les onglets des sites conservent leurs propres indicateurs. Les cibles des commandes de fenêtre mesurent 30 points.

Les [commandes de préparation et de vérification](../../apps/genez-desktop/assets/brand/README.md) s’exécutent hors ligne. Les quatre PNG livrés suffisent à la compilation et à l’exécution.

Pour la palette initiale, le calcul de contraste sur `CARD`, la surface la moins contrastée parmi les quatre fonds principaux, donne **14,24:1** pour le texte, **7,18:1** pour le secondaire et **9,77:1** pour l’accent. Ces rapports sont calculés à partir des luminances relatives sRGB des tokens opaques, sans remplacer une revue de tous les états dessinés. `DISABLED` est réservé aux contrôles inactifs.

Le menu propose « Réduire les animations ». `theme::set_reduced_motion` règle ensemble les transitions et le défilement programmatique ; `theme::motion_time` est utilisé par les contrôles du chrome. La variable `GENEZ_REDUCED_MOTION=1` ou `true` active ce réglage au lancement. La préférence reste en mémoire pendant l’exécution. egui 0.31 ne fournit pas la préférence d’animation du bureau à cette interface : aucune détection automatique OS n’est revendiquée. Le réglage concerne l’interface Genez et ne modifie pas le contenu des sites.

## Apparence et sauvegarde locale

Le module **Profils et paramètres** ouvre d’abord l’onglet **Affichage** ; l’onglet **Profils** conserve le gestionnaire de profils et ses actions. L’éditeur expose **26 rôles RGB opaques** : surfaces, textes, accent et texte sur accent, sélection du rail et texte sélectionné, survol, appui, bordures, sélection de texte, activité, `activity_text` pour le curseur des contrôles actifs, avertissement, erreur et danger. Les valeurs HEX à six chiffres et le sélecteur RGB alimentent un brouillon avec aperçu. **Appliquer** valide et applique les couleurs ; **Annuler** revient à la palette appliquée ; **Réinitialiser** prépare les valeurs initiales, à confirmer avec Appliquer. Les commandes restent accessibles au-dessus du contenu défilant.

La phrase secrète se configure en deux saisies masquées de 15 à 256 caractères. Le [champ de saisie](../../apps/genez-desktop/src/profiles_ui/passphrase.rs) conserve le texte dans un tampon effacé à sa destruction. Le widget reçoit un masque pour le rendu et l’historique d’annulation. Le lanceur et le panneau Profils partagent les mêmes contrôles et la même validation. Entrée ou le bouton valide la saisie.

La protection d’un profil par schéma se configure en **deux étapes** sur une grille 4 × 4. Le premier tracé relie de 6 à 16 points distincts. La confirmation commence sur une grille vide. Les cibles mesurent au moins **44 points**. Les actions Effacer, Annuler et Continuer ou Confirmer restent hors du contenu défilant. Le traitement de la demande remplace la grille par le statut de l’opération. Le [guide XGEN](xgen-local-storage.md) décrit le stockage des clés.

Au déverrouillage, le lanceur centre le nom du profil entre le retour et le bouton de visibilité. La grille, le compteur et les actions fixes restent accessibles à **340 × 560**. Les six repères sous le compteur indiquent la progression vers le minimum. Le dernier point se distingue par un anneau. Les liaisons indiquent le sens du tracé et le segment qui suit le pointeur reste dans la grille.

- Faites glisser la souris ou le doigt, ou sélectionnez les points un à un. Les points traversés sont inclus. Un nouveau glissé recommence le tracé.
- Utilisez **Tab** ou **Maj+Tab** pour naviguer, **Entrée** ou **Espace** pour ajouter un point et **Retour arrière** pour retirer le dernier. **Échap** vide la grille.
- Dans le lanceur ou le panneau Profils, le bouton en forme d’œil masque les points sélectionnés et leurs liaisons. Le compteur reste visible. Ce réglage reste en mémoire dans la vue de déverrouillage et ne modifie aucune donnée du profil.
- Dans le lanceur, relâchez le bouton principal ou levez le doigt dans la grille pour valider un tracé continu de 6 à 16 points. Vous pouvez continuer au-delà du sixième point tant que vous maintenez le geste. Sortir de la grille annule la validation automatique. Une annulation tactile ou une perte de focus efface la saisie.
- Pour les clics séparés, le clavier et le panneau Profils, utilisez **Déverrouiller**. La configuration et la confirmation du schéma conservent leurs boutons respectifs.

Le mode de saisie est fourni par les métadonnées authentifiées du profil verrouillé. Les anciens profils sans champ `pattern_input` gardent le rayon historique fixe de 16 points (`legacy_pixels`) ; les nouveaux schémas utilisent la tolérance proportionnelle au pas de grille (`normalized_grid`). Changer de mode vide le brouillon en cours. Aucun déverrouillage de secours ou essai KDF supplémentaire n’est ajouté ; seuls la définition ou le remplacement explicite d’un schéma peuvent modifier son mode.

Genez exclut la grille des captures utilisées pour les transitions entre panneaux, même quand le tracé est masqué. Le shell vérifie la présence d’une saisie sensible avant et après le dessin pour couvrir une validation ou un effacement pendant la même image. Passer de Profils à Affichage, fermer le panneau, changer de profil ou annuler efface le brouillon et la première confirmation. Le rendu réutilise le dégradé de fond tant que la géométrie et les couleurs ne changent pas. Le mode performance omet ce dégradé. Le survol suit la distance au pointeur. L’animation du dernier point dure au maximum 140 ms et se désactive en mode performance ou mouvement réduit. Le cache d’animation ne conserve ni les points ni les liaisons. Ces mesures n’empêchent pas les captures d’écran du système.

## Langue de l’interface et apparence

Le sélecteur **Français / English** est partagé entre le lanceur et le panneau **Affichage**. Le champ facultatif `language` du document d’apparence accepte `fr` et `en`. Un ancien document sans ce champ conserve le français. Une valeur inconnue déclenche une erreur de lecture. Un changement de langue enregistre la palette déjà appliquée et laisse le brouillon de l’éditeur intact.

Chaque rendu natif lit la langue du contexte egui une fois à son entrée. La garde de portée `i18n::enter` restaure celle de la fenêtre appelante en sortie. Pour un texte fixe, utilisez `tr` et ajoutez sa traduction à `i18n/catalog.rs`. Les messages des services sont regroupés dans `i18n/messages.rs`. Pour une phrase avec des valeurs variables, utilisez `tr_format!` avec les deux formats contrôlés à la compilation. Laissez hors du catalogue les titres de sites, les adresses et le contenu des profils. Le texte d’origine reste disponible si la traduction manque.

Le processus multimédia reçoit le code via `GENEZ_UI_LANGUAGE` à sa création. Les appels ouverts gardent leur langue. Les préférences du profil restent la source de `Accept-Language` et des langues exposées à la page.

La palette est stockée dans le contexte egui et partagée entre les profils de cette fenêtre. Son chargement intervient explicitement au démarrage, depuis **`$XDG_CONFIG_HOME/genez/appearance.xgen`**, ou `$HOME/.config/genez/appearance.xgen` si XDG n’est pas défini. L’enveloppe XGEN v7 (XGF3, suite `0x0309`) est bornée à **128 Kio**, pour **32 Kio** de document déchiffré maximum ; sous Unix, le répertoire de configuration Genez est privé en 0700 et le fichier en 0600. La validation refuse notamment les liens symboliques et les couleurs non opaques. L’absence de fichier conserve les valeurs initiales ; une erreur de lecture ou d’écriture est signalée sans empêcher la navigation.

Au démarrage normal, `AppDataVault` partage la clé d’installation avec le stockage des profils, tout en dérivant une clé propre au contexte de l’apparence. Le service de profils ouvre le coffre via Secret Service avant le chargement de la palette. Le fichier privé `vault.key` contient une enveloppe XGEN v7 qui dépend du trousseau de session. Les tests utilisant un chemin explicite possèdent un coffre temporaire isolé et n’accèdent pas aux préférences réelles. Au chargement d’une palette XGEN v3, Genez authentifie le fichier, valide les couleurs puis relit la nouvelle enveloppe v7 avant le remplacement atomique. Un ancien `appearance.json` valide est chiffré, relu et authentifié avant son retrait ; un original divergent est préservé. Une enveloppe existante corrompue reste prioritaire et interdit le repli vers le JSON ou son écrasement silencieux. Voir [le format et les limites du coffre local](xgen-local-storage.md).

L’écriture passe par un worker dédié, un fichier temporaire privé, sa synchronisation et un remplacement atomique suivi de la synchronisation du répertoire. Le statut « Préférences enregistrées » apparaît quand le service confirme l’écriture. La fermeture attend cet acquittement pendant **une seconde maximum**, sans attendre indéfiniment un thread bloqué. L’installation du thème pendant une relance de profil conserve la palette du contexte et ne relit pas le disque à chaque frame. La réduction des animations et le mode performance restent des préférences de session distinctes du fichier d’apparence.

## Fermeture et changement de profil

La vue de transition remplace la page dès la demande de fermeture, de changement de profil ou de verrouillage. Le panneau mesure les textes avant de calculer son rectangle centré. Le logo réutilise la texture existante. Les courbes reprennent celles de l’accueil. L’indicateur animé demande une nouvelle image après 33 ms. Il reste fixe en mode performance ou avec les animations réduites.

Pour la fermeture et le changement de profil, le service de profils confirme la révision attendue avec `Event::Flushed`. L’interface ne retarde pas la sortie pour jouer l’animation. En cas d’échec, seuls les détails longs défilent. Les actions de reprise restent à portée. Le verrouillage automatique garde son traitement distinct et ne demande aucune intervention pour masquer la page.

## Polices des pages sous Linux

La typographie du chrome egui et les polices des pages Servo restent deux chemins distincts. Le choix de famille proportionnelle du thème concerne uniquement les contrôles du navigateur. Il ne définit ni `font-family` ni feuille de style pour les sites consultés.

Lorsqu’un site demande Arial sans qu’elle soit installée, la résolution de cet alias par Fontconfig peut différer de la recherche native de Servo. Un alias système vers Liberation Sans ne garantit donc pas, à lui seul, que le moteur choisisse cette famille. L’adaptateur Linux `crates/genez-infrastructure/src/native_fonts.rs` prépare une compatibilité locale **Arial → Liberation Sans uniquement si Arial est absente et si Liberation Sans est installée**. Une vraie installation d’Arial reste prioritaire. Si aucune substitution n’est disponible, le navigateur conserve la configuration système.

Cette adaptation prépare une configuration Fontconfig réservée aux processus de page, qui inclut la configuration système et un répertoire temporaire privé contenant des liens vers les variantes installées de Liberation Sans. Elle ne modifie ni les fichiers de polices ni la configuration Fontconfig de l’hôte. Les choix explicites `FONTCONFIG_FILE`, `FONTCONFIG_PATH` et `FONTCONFIG_SYSROOT` sont conservés : une configuration utilisateur n’est pas remplacée par la substitution automatique. Aucun CSS ni script de correction n’est injecté dans les documents Web.

Les lectures `fc-*` ont des délais et volumes de sortie bornés. La préparation est différée au worker qui ouvre la première page, avant le lancement du moteur ; elle ne bloque pas le thread d’interface. Un `OnceLock` partagé par la configuration `Arc` réutilise ensuite le résultat entre les onglets, sans relancer cette découverte à chaque frame ou navigation. Le répertoire temporaire reste vivant tant que cette configuration est utilisée et est nettoyé lors de la libération de sa dernière référence.

Le correctif agit à l’exécution sur l’environnement des workers : il ne demande pas de reconstruire Servo et n’installe aucune police. Il ne garantit pas une identité de rendu avec Firefox sur toute page ou toute distribution. Les résultats effectivement exécutés et leurs limites doivent être lus dans [la validation](../validation.md) ; aucune nouvelle mesure typographique n’est déduite de cette description des sources.

## Géométrie et navigation

Les dimensions des champs Web sont calculées dans Servo/Stylo. L'attribut
`rows` d'un textarea utilise la hauteur de ligne (`lh`), y compris lorsque
`line-height: normal` dépend des métriques de la police. Le fournisseur natif
réutilise le même `FontContext` que le texte en ligne et déclare sa dépendance
aux métriques pour les recalculs de style. L'éditeur et le placeholder d'un
textarea restent distincts de la règle de hauteur minimale propre aux inputs
mono-lignes. Modifier ou supprimer `rows` ou `cols` invalide les indications
de taille sur le seul élément concerné ; les dimensions CSS de l'auteur
restent prioritaires. La [provenance des correctifs](../../engines/genez-servo/vendor/README.md)
décrit ces changements natifs ; ils n'ajoutent ni CSS ni JavaScript aux sites.

Le test [`text_controls_smoke.py`](../../engines/genez-servo/tests/text_controls_smoke.py)
exerce le vrai moteur avec saisie native, références DOM et pixels de glyphes.
Il conserve le cas Google moderne (`rows=1`, police de 16 px, interligne de
22 px, padding supérieur de 14 px et bordure inférieure de 8 px), des variantes
de police et de lignes, les mutations de style et de `rows`/`cols`, ainsi que
les unités `lh`/`rlh`. Les
captures RAW et différentielles sont comparées sur le même état stabilisé.

### Disposition et organisation des onglets

**Profils et paramètres → Affichage → Navigation** applique immédiatement la position choisie. En mode **Gauche** ou **Droite**, la colonne mesure 240 points initialement, de 180 à 360 points après réglage et 56 points une fois réduite. Le séparateur prévisualise la largeur pendant le geste. Le relâchement déclenche un seul changement de taille de la page. Le profil conserve la disposition indépendamment de la session.

En mode **Haut**, la bande mesure 34 points et les onglets 30 points de haut. La largeur de chaque onglet et de chaque en-tête de groupe suit la mesure de son libellé, de son icône et de ses commandes. Un groupe réserve aussi la place de son compteur. La largeur visible est plafonnée à 228 points. Les titres longs se compriment avant le défilement horizontal. Un changement du titre, du groupe ou de la densité de pixels déclenche une nouvelle mesure. Le dessin, le recentrage de la sélection et le glisser-déposer utilisent les mêmes limites. Le bouton **Nouvel onglet** reste hors de la zone défilante.

En mode **Gauche** ou **Droite**, la liste commence directement sous la commande de réduction de la colonne. Les lignes mesurent 35,2 points de haut et leur espacement 3,2 points, en mode étendu comme en mode icônes. Le bouton **Accueil** de la barre d’outils sélectionne l’onglet d’accueil ou en ouvre un si nécessaire. La colonne et le menu Genez omettent le bouton **Nouvel onglet**. **Ctrl+T** crée toujours un onglet supplémentaire dans la limite de la session. Le menu contextuel d’un groupe permet aussi de créer un onglet dans ce groupe.

Dans la colonne réduite, Genez affiche une initiale locale du domaine quand elle est disponible. Les symboles de route et de chargement gardent la priorité. Le survol ou le focus clavier révèle le titre, sans requête d’icône au site.

Le contrôleur [`tabs.rs`](../../crates/genez-application/src/tabs.rs) maintient un ordre unique pour les pages et garantit que chaque groupe occupe une plage contiguë. Déplacer un bloc effectue une rotation de cette plage avec ses voisines. Les identifiants des onglets, les sessions de page, leurs routes et l’onglet sélectionné restent inchangés. La liste visible réutilise ses indices tant que l’organisation et la sélection restent identiques. Seules les lignes à l’écran sont dessinées.

Un clic droit ouvre les commandes de l’onglet ou du groupe. Les bords de chaque ligne permettent l’insertion. Déposer sur le centre d’un groupe ajoute l’onglet à ce groupe. Pour réunir deux onglets, maintenir le pointeur 350 ms au centre d’un onglet indépendant, puis relâcher et confirmer le nom et la couleur. Le groupe disparaît quand son dernier onglet le quitte. Replier un groupe garde son onglet actif accessible. Les onglets masqués restent dans le parcours clavier.

La session chiffrée du profil conserve les plages, noms, couleurs RGB et états de repli quand l’historique et la restauration sont actifs. La restauration partielle recalcule chaque plage et écarte les groupes vides. Les profils antérieurs s’ouvrent avec les onglets en haut et les anciennes sessions restent lisibles. Désactiver l’historique ou effacer les données privées supprime les groupes. Les groupes créés sans historique restent temporaires et sont oubliés à la réactivation.

### Indicateurs Linux

Le module `resources.rs` échantillonne les compteurs Linux toutes les trois secondes sur un fil dédié. Il parcourt les enfants des tâches de Genez. La différence de temps utilisateur et système est rapportée au temps total de tous les processeurs, en associant chaque PID à son instant de démarrage. Les processus terminés entre deux relevés peuvent échapper au calcul. La mémoire additionne les parts physiques proportionnelles de `smaps_rollup`. La mesure est signalée comme estimée si seule la mémoire résidente est disponible pour certains processus. Les valeurs sont locales et transitoires. La barre reste déplaçable.

### Commandes et panneaux

La barre de navigation de **32 points** regroupe retour, avance, recharger/arrêter, adresse, favori, téléchargements, confidentialité et menu. Le champ et les cibles de navigation mesurent **27,6 points** de haut. Le texte de l’adresse mesure environ 15 points et les icônes 16 points. La saisie et la lecture utilisent le même axe et la même police. Le bouton de zoom s’affiche seulement hors de 100 % si la place suffit. L’abréviation au repos conserve l’URL complète pour l’édition et la copie. `Échap` ou une sortie sans validation rétablit l’adresse chargée.

Le rail, la barre d’outils et le menu détaillé utilisent les mêmes destinations et les mêmes actions : Accueil, Portefeuille, Porte-clef, Cloud, Favoris, Historique, Téléchargements, Extensions, Sécurité, Analyse et Profils et paramètres. En mode Haut, le rail reste fixé à **56 points**, avec icônes, infobulles et libellés accessibles ; il défile lorsque la hauteur manque, sans s’élargir pour afficher du texte. Accueil sélectionne son onglet. Les autres destinations ouvrent **un seul module joint au rail**, avec **384 points de contenu maximum à partir de x=56**. Le fond forme une surface continue de **x=0 à x=440**, sans intervalle entre le rail et son contenu. La largeur et la hauteur sont bornées par la fenêtre. Le module se superpose au site et conserve son viewport, sa session, ses onglets et sa frame ; aucun déplacement ni rechargement de page n’est nécessaire.

Cliquer de nouveau sur le module actif le ferme ; choisir un autre module remplace son contenu dans la même extension. Le premier bouton des outils et `Ctrl+Maj+B` ferment le module actif ou rouvrent le dernier module utilisé, Favoris initialement. Les commandes Favoris, Historique et Téléchargements de l’accueil, du menu, de la barre et du clavier rejoignent ces mêmes modules. Sécurité, Analyse et Profils disposent de contenus défilants bornés et d’actions accessibles. Le menu hamburger et la confidentialité de l’URL gardent des popovers de **352 points maximum à droite** ; ils partagent le contrôleur de panneau unique avec les modules.

L’ouverture place le focus sur un titre nommé pour lire le contexte, puis Tab rejoint les actions. `Échap` et la fermeture explicite rendent le focus au déclencheur. L’entrée dans un panneau libère les boutons et le focus détenus par la page ; ses clics, touches, textes et molette restent isolés. Le geste qui ferme est consommé ; dès la frame suivante, le snapshot sortant est uniquement peint, sans widget, hit-test ni focus, et les nouvelles interactions rejoignent la page.

| Raccourci Linux/Windows | Action |
| --- | --- |
| `Ctrl+L`, `Alt+D`, `F6`, `Ctrl+K` ou `Ctrl+E` | Éditer l’adresse complète |
| `Alt+Début` | Afficher l’accueil |
| `Ctrl+T` / `Ctrl+W` | Ouvrir / fermer l’onglet |
| `Ctrl+Tab` / `Ctrl+Maj+Tab` | Onglet suivant / précédent |
| `Ctrl+Maj+Page précédente` / `Ctrl+Maj+Page suivante` | Déplacer l’onglet actif d’une place |
| `Maj+F10` | Ouvrir le menu de l’onglet ou du groupe ayant le focus |
| `Ctrl+R` ou `F5` | Recharger |
| `Alt+←` / `Alt+→` ou boutons latéraux | Précédent / suivant |
| `Ctrl+Page précédente` / `Ctrl+Page suivante` | Changer d’onglet |
| `Ctrl+1` à `Ctrl+8`, `Ctrl+9` | Choisir un onglet par position, ou le dernier |
| `Ctrl+F4` ou clic central sur un onglet | Fermer un onglet |
| `Ctrl+molette` / `Maj+molette` | Zoom de la page / défilement horizontal |
| `F3` / `Maj+F3` ou `Ctrl+G` / `Ctrl+Maj+G` | Résultat suivant / précédent |
| `Ctrl+D` | Ajouter / retirer le favori courant |
| `Ctrl+H` | Historique |
| `Ctrl+J` | Téléchargements |
| `Ctrl+Maj+B` | Fermer le module actif ou rouvrir le dernier module |
| `F11` | Plein écran |
| `Échap` | Annuler le déplacement ou l’édition, fermer le menu ou le panneau, ou arrêter le chargement selon le contexte |

Les raccourcis applicatifs utilisant `COMMAND` suivent le modificateur de commande de la plateforme. Lorsque le navigateur n’a aucune action de fermeture ou d’arrêt à effectuer, la page conserve `Échap`.

Le routeur retire les événements réservés au navigateur avant la transmission au document. Il filtre les deux phases des boutons latéraux. Les raccourcis de commande excluent la combinaison Ctrl+Alt utilisée par AltGr. Une page reçoit un relâchement de touche uniquement si elle a reçu son appui. Les événements de zoom sont regroupés par image et passent par le même réglage borné que le clavier. La fraction de déplacement d’un pavé tactile est abandonnée après 250 ms, lors d’un changement de direction ou d’une interruption.

### Fondu du flou des panneaux

Avec les onglets latéraux, la surface du panneau est fixe et son opacité varie. Pour une opacité de panneau `p` et une teinte d’opacité `t`, la teinte couvre déjà une fraction `p × t` du flou. Le fond reçoit donc l’opacité `p × (1 − t) / (1 − p × t)`. Sa contribution finale vaut `p × (1 − t)`. La somme des deux couches suit alors `p`, comme le contenu. La commande OpenGL reçoit cette valeur explicitement car les couleurs modifiées par egui ne s’appliquent pas aux fonctions de dessin natives. La page conserve son rendu direct et son cache.

Les [raccourcis du guide](../guide.md#organiser-les-onglets) et les [tests de transition](../validation.md) couvrent les trois positions d’onglets.

## Redimensionnement de la fenêtre

La fenêtre de navigation et le lanceur utilisent leurs décorations personnalisées et le redimensionnement natif : `ViewportBuilder` déclare explicitement `resizable(true)` ; la navigation impose une taille minimale de **900×620 points**, contre **480×520** pour le sélecteur de profils. Les huit anciennes zones `Area` au premier plan ont été supprimées. `window_chrome.rs` détecte les bords dans une bande de **6 points** et les coins dans un carré de **14 points**, avec priorité aux diagonales. Ces zones n’ajoutent aucune marge au viewport Web.

Le contrôleur lit l’appui primaire avant les panneaux et la page, puis émet une seule commande native `ViewportCommand::BeginResize`. Il utilise directement l’événement d’appui primaire : le gestionnaire de fenêtres reçoit la demande pendant cet appui, nécessaire notamment pour le numéro de série de pointeur Wayland. Le correctif supprime la concurrence des huit couches au premier plan et filtre explicitement le bouton primaire. La taille effective et sa limite minimale sont appliquées par la chaîne native egui-winit/winit. Le curseur de bord ou de diagonale est appliqué après la peinture du contenu pour rester visible.

Pendant ce geste et sa frame de fin, la page ne reçoit ni clic, ni touche, ni molette ; les commandes du chrome et des panneaux sont suspendues. Les appuis secondaires, un glissement déjà commencé au centre et un lot d’événements contenant un appui puis son relâchement ne déclenchent pas de redimensionnement tardif. La dernière transition de bouton doit être l’appui primaire encore actif ; une transition ultérieure d’un autre bouton invalide la demande et évite d’utiliser un numéro de série Wayland obsolète. Une perte de focus ou `PointerGone` libère la propriété du geste ; un nouvel appui repart proprement même si le compositeur natif a absorbé le précédent relâchement. Aucune commande de redimensionnement ni curseur associé n’est émis en mode maximisé ou plein écran.

La détection géométrique a un coût constant ; elle utilise les événements déjà fournis à egui, sans huit couches d’interaction supplémentaires, thread, timer ou boucle de polling. Le viewport Servo suit toujours la taille de contenu disponible par le chemin de resize existant.

Les tests contrôlent les huit directions à trois densités, sans panneau, avec le menu, avec la confidentialité et avec le module Historique, soit **96 combinaisons**. Ils vérifient les commandes natives et l’isolation des entrées, mais ne simulent pas le comportement réel d’un gestionnaire de fenêtres. Le geste physique sur Wayland, X11 et Windows reste à vérifier en session graphique ; voir [le lot de validation correspondant](../validation.md).

## Origine, confidentialité et session

L’inspecteur affiche l’origine de l’URL active en distinguant une navigation demandée, une adresse en erreur et une page consultée. Le schéma HTTPS ne prouve pas un état TLS exposé : **TLS/certificat et protection du pistage restent « Non évalué »**. Aucun compteur de traqueurs ni résultat de certificat n’est inventé. Le popover renvoie aux réglages globaux réels ; les restrictions par origine de la session sont décrites dans le [guide du runtime](browser-runtime.md).

Le panneau Historique expose un interrupteur en en-tête. Le désactiver ferme les onglets et efface les visites, l’analyse et la session restaurable du profil. Les favoris et cookies ont des commandes indépendantes. La vue Sécurité et confidentialité permet de choisir la politique des cookies et d’effacer les domaines. Dans les réglages d’un profil, Chiffrement XGEN v7 donne accès au schéma d’effacement global après enregistrement du schéma principal. Réseau · proxy et VPN définit les routes, accessibles également par clic droit sur un onglet. Voir [les limites de confidentialité](../security.md).

L’étoile et `Ctrl+D` manipulent la même collection de 128 favoris maximum, chiffrée pour le profil. L’accueil en présente jusqu’à huit et une commande d’ajout. L’historique reprend au plus 256 visites chargées observées pendant la session ; les listes de panneaux sont bornées. La recherche de l’accueil et la barre d’adresse utilisent le même chemin de normalisation et de navigation.

## Capacités effectives et limites

L’[accueil natif](../../apps/genez-desktop/src/home_view.rs) réunit la signature Genez, « Explore without the noise. », le champ de recherche et les favoris sur une à trois colonnes. La largeur disponible détermine le nombre de colonnes. La position du champ reste stable pendant la frappe. `HomeState` retient au plus huit indices et recalcule les correspondances après modification de la saisie ou de la collection. Le filtre `Favorite::matches_query` est commun à l’accueil et à la bibliothèque. Ni l’affichage ni le filtrage ne contactent de service distant.

Le décor réutilise un seul maillage egui tant que les dimensions, l’axe du champ, l’échelle et la palette restent identiques. Il n’ajoute ni minuterie ni texture. En mode performance, l’accueil libère le maillage et utilise la couleur de fond du thème. Les indicateurs de ressources de la barre de titre utilisent les pictogrammes vectoriels de `widgets.rs`. Le relevé reste sur le fil de travail de `resources.rs`.

Les panneaux de portefeuille, Porte-clef, téléchargements et extensions décrivent leur état réel. **Porte-clef est un emplacement d’interface sans backend de stockage d’identifiants ou de clés de sites** : aucune clé n’y est créée, importée ou exposée. Il est distinct du coffre XGEN interne utilisé pour les données applicatives. La connexion de portefeuille, la signature, l’injection d’un fournisseur Web3, les autorisations dApps par origine et le chargement d’extensions ne sont pas fournis. La vue Web3 reste un accès à des sites HTTPS ; elle ne simule ni compte ni connexion. L’assistant IA local est également absent.

Chaque carte présente le titre, le domaine et l’icône déjà enregistrée avec le favori. Une initiale remplace l’icône manquante. Le survol révèle l’adresse complète. L’icône fournie par le site ne garantit ni son identité ni son statut TLS.

## Présentation et coût

Le renderer conserve sa texture et n’importe pas de nouvelle frame lorsque les pixels sont inchangés. Les animations des contrôles ne programment des redessins que pendant leur transition. Les panneaux actifs ne demandent pas un autre viewport au moteur ; ils bloquent les entrées de page, sans interrompre la présentation des frames. Après fermeture, le snapshot sortant reste décoratif : le geste de fermeture est isolé, puis la page reçoit les nouveaux événements dès la frame suivante. Un nouveau clic sur une image aux anciennes dimensions attend la nouvelle frame.

Le verre des modules utilise `glass.rs` : seule la région recouverte est prélevée dans la `PageFrame` CPU déjà disponible. Un pas de **6 points** produit une image réduite bornée à **96×240 pixels**, adoucie par **trois passes de flou boîte séparables**. La texture mise en cache est liée à la session, à la géométrie et à la révision de source. Les changements de frame mettent le verre à jour au maximum à **15 Hz** ; une source immobile ne programme aucune boucle de rafraîchissement. Un changement de session ou de géométrie invalide immédiatement le cache. Aucune capture Servo, lecture GPU ou modification du document n’est ajoutée par cet effet.

Une teinte de panneau à **0,86** recouvre la région floutée. Sans frame utilisable, le panneau utilise une teinte native à 0,94 et ne conserve pas les pixels d’un ancien site ; en mode performance, sa surface est opaque et le cache est libéré. Les pixels du site hors de l’empreinte effectivement peinte du module et de son ombre restent inchangés.

Les boîtes bornées et la contre-pression Servo restent celles de l’architecture existante : entrées regroupées à 128 commandes et 2 Mio, réserve d’écriture de 64 commandes et 16 Mio, clics et touches ordonnés. L’ouverture des panneaux ne relance ni le réseau ni le moteur. Aucun gain de vitesse face à un autre navigateur n’est déduit de cette refonte.

## Construction et captures

Les résultats de compilation, les exécutables installés et leurs empreintes sont consignés dans [le bilan de validation](../validation.md), qui distingue chaque lot. Le lot historique du précédent logo PNG et des polices comprend **121 tests distincts**, dont une intégration native DOM/Canvas exécutée explicitement, ainsi que les smokes interne et Servo du desktop installé. Ses deux captures du shell restent conservées avec leur provenance ; elles ne décrivent pas la nouvelle source SVG. Aucun classement de performance entre navigateurs n’en est déduit.

Pour vérifier l’accueil sans lancer de page Web, exécutez les tests natifs sur un dépôt préparé. La variable de capture est facultative. Pour exporter les deux palettes, définissez-la avant la commande.

```sh
export GENEZ_MINIMAL_CAPTURE_DIR="$(mktemp -d)"
CARGO_TARGET_DIR="$PWD/.tooling/dev-host" sh scripts/dev-local.sh test --offline --locked \
  -p genez-desktop --bin genez -- home_ resources::tests
```

Pour contrôler les deux langues, la persistance et l’écran de fermeture, les tests suivants utilisent des profils temporaires. La variable de capture permet aussi d’obtenir les vues anglaises des onglets.

```sh
export GENEZ_LANGUAGE_CAPTURE_DIR="$(mktemp -d)"
CARGO_TARGET_DIR="$PWD/.tooling/dev-host" sh scripts/dev-local.sh test --offline --locked \
  -p genez-desktop --bin genez -- language_ saving::tests grouped_layout_captures
```

Avec les exécutables de production issus de `sh scripts/build-browser.sh`, utilisez la commande suivante pour exporter l’accueil hors écran.

```sh
./target/debug/genez --preview /tmp/genez-home.png --size 1519x902
```

Les deux tests de navigation réelle nécessitent un moteur compilé avec le même mode que le banc de test. Utilisez le [moteur de développement](../guide.md#inspecter-et-développer) et le confinement Linux. Ces tests vérifient la saisie, le défilement et le changement de document sur des pages locales. Le second parcours utilise un serveur en boucle locale.

```sh
GENEZ_SANDBOX=1 GENEZ_SERVO_RENDERER=software GENEZ_AUDIO_SINK=fakesink \
GENEZ_SERVO_EXECUTABLE="$PWD/.tooling/dev-engine/debug/genez-servo" \
GENEZ_SERVO_LIBRARY_PATH="$PWD/.tooling/servo-sysroot/usr/lib/x86_64-linux-gnu" \
CARGO_TARGET_DIR="$PWD/.tooling/dev-host" sh scripts/dev-local.sh test --offline --locked \
  -p genez-desktop --bin genez -- --ignored --test-threads=1 live_browser_tests
```

Les 16 captures du lot Minimal Desktop précédent distinguent accueil, navigation, menu développé et confidentialité sur quatre tailles : 1024×768, 1366×768, 1519×902 et 1920×1080. Elles précèdent la restauration du logo original. Les captures de page utilisent une vraie image produite par Servo à partir d’un document local inchangé. Ce lot avait comparé 12 272 403 pixels visibles aux PNG sources, strictement identiques hors des rectangles des panneaux. Il ne décrit pas le nouveau module avec verre ; les nouvelles comparaisons excluent son empreinte peinte réelle, ombre comprise. Les tests de géométrie couvrent aussi les échelles 1 / 1,25 / 2. Ces contrôles ne valident ni Internet, ni une session graphique Ubuntu, ni un GPU physique. Les fichiers historiques `genez-home*.png` et `chrome-*.png` restent attribués aux anciennes interfaces ; voir [les preuves et leurs lots](../validation.md).

## Ordre des couches et déplacement natif

La page reste en couche Background, la zone de fermeture extérieure en Middle et la navigation en Foreground. Le contenu du module et son snapshot sortant sont des sous-couches directes de la navigation : le fond de verre ne peut pas les recouvrir après une réouverture. Plusieurs appels `move_to_top` seuls ne garantissent pas cet ordre dans egui.

Le header principal et le lanceur partagent `WindowChrome::title_bar`. La zone libre après le bouton nouvel onglet et avant les commandes système reçoit les appuis primaires courants ; elle ne couvre ni les onglets ni les commandes. Le titre est enregistré en survol uniquement, et le contrôleur natif conserve son propre état borné de geste, pour rester indépendant d’un relâchement absorbé par le compositeur. Une nouvelle pression reprend immédiatement ; le double-clic exige deux clics complets de titre sans déplacement. Les bords de redimensionnement restent prioritaires.
