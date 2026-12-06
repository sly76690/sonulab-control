# SLY SonuLab Knowledge Base
Initialisation : 2026-12-04. Référentiel R&D, distinct de main.
## Références matérielles
| ID | Sujet | Version | Statut | Source | Vérifié le |
|---|---|---|---|---|---|
| FW-001 | StompStation PRO de référence SLY, charge des PNAM | 2.5.3 | Confirmé par utilisateur, pas de test indépendant | Déclaration utilisateur du 04/12/2026 | 2026-12-04 |
| FW-002 | Capture upstream, 612 noeuds | 2.2.4 | Observé par auteur upstream | docs/protocol.md; tests/fixtures/pro_tree.txt | 2026-12-04 |
| PRO-001 | Trames texte, CRLF interne, NUL final; browse/read | 2.2.4 | Documenté et observé upstream | docs/protocol.md | 2026-12-04 |
| PRO-002 | USB CDC et BLE Nordic UART | 2.2.4 | Observé upstream; compatibilité 2.5.3 non testée | crates/core/src/serial.rs; crates/core/src/ble.rs | 2026-12-04 |
| PRO-003 | Ecriture paramètres, presets, router | 2.2.4 | Implémenté, validation matérielle à compléter | crates/core/src/client.rs; docs/development.md | 2026-12-04 |
| PRO-004 | Sauvegarde preset, dmove, sélection modèles | 2.2.4 | Simulation uniquement | app/src-tauri/src/lib.rs | 2026-12-04 |
| NAM-001 | Listes nam_amp, nam_drive, ir_list | 2.2.4 | Observé upstream, transfert non validé | tests/fixtures/pro_tree.txt | 2026-12-04 |
| PNAM-001 | Paramètres dynamiques, assignations CC, transfert PNAM | 2.5.3 | À caractériser | Capture locale à réaliser | 2026-12-04 |
| MIDI-001 | Noeuds ctrl avec ref/src midicc et midipc | 2.2.4 | Observé upstream, valeurs propres à la capture | tests/fixtures/pro_tree.txt | 2026-12-04 |
| ARCH-001 | Rust/Tauri/Svelte; simulateur et CLI | upstream | Inspection statique | Cargo.toml; app/package.json; crates/ | 2026-12-04 |
| LEG-001 | MIT déclaré dans Cargo.toml; portée globale à confirmer | upstream | Licence globale non établie | Cargo.toml; absence de LICENSE dans arbre inspecté | 2026-12-04 |

## Sources à surveiller
- https://github.com/cardinal252/sonulab-control — commits, releases, issues, docs, tests.
- https://www.voidxdevteam.com/voidx-control/voidx-protocol/ — spécification du protocole.
- https://github.com/voidxdevteam/voidx-public-app — sources publiques du constructeur, produit apparenté; ne pas assimiler au firmware PRO.
- Canaux officiels SonuLab : identifier et vérifier les URL avant de les ajouter.
- https://github.com/sly76690/ParaNAM-Trainer — compatibilité des exports et évolutions SLY.
## Politique de veille
Chaque nouvelle observation reçoit un identifiant, une date de publication si connue, une date de vérification, une URL précise, une version cible, un niveau de preuve et un impact SlyRig/SlyTrainer/SlyDAW. Conserver l'historique; ne pas écraser une ancienne observation. Distinguer annonce, documentation, observation matérielle upstream, confirmation utilisateur, simulation, test matériel SLY. Ne jamais déduire la compatibilité entre versions. Aucune mise à jour automatique du firmware ni fusion de code. Ne pas publier identifiants matériels, clés, captures brutes privées.
## Priorités
1. Vérifier les publications officielles concernant 2.5.3 et les versions suivantes.
2. Capturer l'arbre 2.5.3 avec NAM puis PNAM, anonymiser et comparer.
3. Caractériser les paramètres PNAM, leurs CC et leurs transferts.
4. Mesurer les latences et construire une API locale à session unique.
## Journal
- 2026-12-04 : base initiale créée à partir de l'audit statique et de la correction firmware utilisateur. Aucun test matériel ni compilation effectués.

## Veille 2026-12-05
| ID | Sujet / version | Preuve et date | Source | Impact |
|---|---|---|---|---|
| FW-003 | PRO 2.5.3, dernière version affichée par Sonulab; PNAM amélioré, corrections USB/MIDI, VoidX-Control 4.4 requis | Changelog officiel consulté 2026-12-05, date de publication non indiquée | https://sonulab.com/stompstationpro/ | SlyRig: tester sur 2.5.3; SlyTrainer: ne pas extrapoler les formats; SlyDAW: revalider MIDI |
| LEG-002 | Upstream adopte Apache-2.0, ajoute LICENSE et déclare la licence UI/workspace | Commit 2026-12-04 18:24 UTC; remplace le constat historique LEG-001 pour ce nouvel état upstream uniquement | https://github.com/cardinal252/sonulab-control/commit/1b571e93106d90d2e58ce8182c5f0e6c0eab1809 | SlyRig: intégrer la licence et conserver notices lors d'une future synchronisation autorisée |
| UX-001 | Upstream v0.2.1: édition chaîne sur pédale, menu contextuel, grille; v0.2.0: Live, accordeur, thèmes, sélecteur d'effets | Release 2026-12-04 20:09 UTC et commits; pas de test SLY ni preuve 2.5.3 | https://github.com/cardinal252/sonulab-control/releases/tag/v0.2.1 ; https://github.com/cardinal252/sonulab-control/commit/1105d7f836ccbd0b9f65a99d586ef0ec1db84fd9 ; https://github.com/cardinal252/sonulab-control/commit/cfd06694526e07f4644e40864e31f2ecb13de796 | SlyRig: réévaluer baseline et éviter de redévelopper les écrans; SlyDAW: examiner Live sans présumer une API |
| EXT-001 | TonePush 0.12.1 documente sauvegardes vérifiées, transferts NAM/IR et presets, routage parallèle, garde de restauration | Documentation tierce consultée 2026-12-05; auteur rapporte tests 1.5.12/2.0.10/2.2.6 uniquement; PNAM 2.5.3 non validé | https://docs.tonepush.rocks/stompstation-pro/ | SlyRig: benchmark protocole et sauvegardes avant écriture; SlyTrainer: piste de transfert à caractériser; SlyDAW: références de routage |
| MIDI-002 | Rapport communautaire: quatre assignations par contrôleur local, crossfade et rappel MIDI par preset; incident après changement de preset résolu selon auteur par réinstallation | Rapport tiers 2026-11-24, firmware 2.5.3 / VoidX 4.4; non reproduit SLY | https://namforum.com/index.php?action=recent | SlyDAW: tester rappel et multi-assignation; SlyRig: inspecter les contrôleurs |
| UX-002 | Sonulab présente un nouvel éditeur beta Windows pour organiser les presets | Page officielle consultée 2026-12-05, version/date non indiquées | https://sonulab.com/stompstationpro/ | SlyRig: benchmark UX, aucune compatibilité Mac ou API déduite |

Contrôles complémentaires: spécification VoidX publique consultée (https://www.voidxdevteam.com/voidx-control/voidx-protocol/), confirme le modèle requête/réponse et la terminaison NUL; aucune extension PNAM explicite constatée. Upstream: aucune issue retournée, dernière tête observée fe256e9126cdaea3b18987b9b39b0969716fd3bd. Releases voidx-public-app: aucune retournée. ParaNAM-Trainer sly/development: accès API 404, veille non concluante. Aucun test matériel, aucune mise à jour firmware ni fusion.

## Veille ciblée 2026-12-06 — SSP Linux Controller
Source additionnelle à surveiller : https://github.com/obiwanconobi/ssp-linux-controller (MIT, branche master, dernier push observé 2026-12-06 02:34 UTC; arbre 08307eafa7bc38e9d75beb3cf7617213b77da310).
| ID | Sujet / version | Preuve | Source | Impact |
|---|---|---|---|---|
| EXT-002 | SSP Linux Controller, Rust/Tauri/React, modules indépendants et actor | Inspection statique 2026-12-06 | https://github.com/obiwanconobi/ssp-linux-controller/blob/master/README.md ; https://github.com/obiwanconobi/ssp-linux-controller/blob/master/apps/desktop/src-tauri/src/actor.rs | SlyRig : benchmark de baseline avant choix définitif |
| PNAM-002 | 2.5.3 : pfloat, vtype JSON pour switches, ParametricSlimmableContainer, ParametricOutputGain, listes PNAM amp/drive 10 chacune | Essais tiers 2026-11-21, vérifiés documentairement 2026-12-06. Attention : exemple de valeur 0.5 et règle index/(N-1) nécessitent vérification de l'encodage/arrondi | https://github.com/obiwanconobi/ssp-linux-controller/blob/master/docs/FIRMWARE_2.5.3.md | SlyTrainer : métadonnées et validation; SlyRig : contrôles dynamiques; SlyDAW : automatisation à tester |
| PRO-005 | Deux lecteurs TCP simultanés sur 2.5.3; USB descripteur modifié | Essais tiers 2026-11-21, vérification documentaire 2026-12-06 | https://github.com/obiwanconobi/ssp-linux-controller/blob/master/docs/FIRMWARE_2.5.3.md | SlyRig/SlyDAW : lecteur concurrent possible, arbitrage des écritures toujours recommandé |
| UPLOAD-001 | Module de transfert NAM/PNAM gzip, IR décodées, ACK, prévalidation, téléchargement | Code inspecté 2026-12-06 ; validations matérielles partielles rapportées par auteur, aucune SLY | https://github.com/obiwanconobi/ssp-linux-controller/blob/master/crates/stomp-upload/src/lib.rs ; https://github.com/obiwanconobi/ssp-linux-controller/blob/master/docs/REMAINING_VALIDATION.md | SlyTrainer/SlyRig : benchmark et réutilisation sous licence avant développement |
| SAFE-001 | Soft-brick 2.5.3 après NAM synthétique invalide le 2026-11-22; reflash standard insuffisant | Incident tiers documenté; consulté 2026-12-06 | https://github.com/obiwanconobi/ssp-linux-controller/blob/master/docs/DEVICE_SAFETY.md | SlyTrainer/SlyRig : refuser modèles vides, synthétiques ou invalides; tests synthétiques sur simulateur uniquement; sauvegarde et récupération avant écriture persistante |
| QA-001 | Tests matériels tiers : lecture, gate, EQ, routeur, annulation upload et remplacement de slot; validations restantes dont suppressions PNAM/IR/presets | Documentation consultée 2026-12-06 | https://github.com/obiwanconobi/ssp-linux-controller/blob/master/docs/HARDWARE_VALIDATION.md ; https://github.com/obiwanconobi/ssp-linux-controller/blob/master/docs/REMAINING_VALIDATION.md | SlyRig : reprendre checklist; ne pas assimiler aux tests SLY |
Aucun changement de baseline, de firmware ou de code. Comparer les trois projets identifiés avant de choisir le socle SLY.

## Veille quotidienne 2026-12-06
| ID | Sujet / version | Preuve et date | Source | Impact |
|---|---|---|---|---|
| PRO-006 | Cardinal252 v0.4.0 : save, save-as, nouveau preset, dmove et suppression | Release 2026-12-05 12:34 UTC; auteur rapporte validation USB sur presets jetables, firmware non établi ici. Actualise PRO-004 pour les presets seulement | https://github.com/cardinal252/sonulab-control/releases/tag/v0.4.0 | SlyRig : réutiliser gestion presets après validation locale; SlyDAW : vérifier rappel et stabilité; SlyTrainer : aucun transfert PNAM déduit |
| PRO-007 | Save-as : ordre JSON value puis save déterminant selon auteur; apparition différée dans liste, polling nécessaire | Capture réelle et correction rapportées 2026-12-05; docs/protocol.md au commit 8c8cc149ac115cdf176e226c596451ae479985ad; non reproduit SLY | https://github.com/cardinal252/sonulab-control/blob/8c8cc149ac115cdf176e226c596451ae479985ad/docs/protocol.md | SlyRig : sérialisation explicite, lecture après écriture et timeout; SlyDAW : ne pas confondre ACK et persistance |
| QA-002 | v0.4.0 : stompsim --forward, capture des échanges avec pédale réelle, redaction et écoute localhost; fonctions MIDI/knobs et sélection modèles encore non confirmées | Release et documentation 2026-12-05, inspection documentaire 2026-12-06 | https://github.com/cardinal252/sonulab-control/releases/tag/v0.4.0 ; https://github.com/cardinal252/sonulab-control/blob/8c8cc149ac115cdf176e226c596451ae479985ad/docs/development.md | SlyRig : outil de recherche et politique de capacités; SlyDAW : MIDI réel à valider séparément; SlyTrainer : simulateur avant déploiement |
| UX-003 | Cardinal252 v0.3.0 Wi-Fi, routage parallèle, connexion; v0.4.1 corrections drag tactile et sortie de groupe parallèle, tests CI | Releases 2026-12-05 10:01 et 16:00 UTC; pas de test SLY | https://github.com/cardinal252/sonulab-control/releases/tag/v0.3.0 ; https://github.com/cardinal252/sonulab-control/releases/tag/v0.4.1 ; https://github.com/cardinal252/sonulab-control/commit/319e603d20381b7d963754b9fb724a5d346a48f1 | SlyRig : baseline à réévaluer ultérieurement, pas de développement immédiat |
| EXT-003 | SSP Linux Controller v0.8.5 : restauration session après rechargement WebView, reconnexion et cycle Android/Tone3000 | Commit 2026-12-06 02:26 UTC et release; non testé SLY | https://github.com/obiwanconobi/ssp-linux-controller/commit/08307eafa7bc38e9d75beb3cf7617213b77da310 ; https://github.com/obiwanconobi/ssp-linux-controller/releases/tag/v0.8.5 | SlyRig : benchmark résilience session, priorité secondaire; aucune nouvelle compatibilité PNAM déduite |
| SLY-001 | ParaNAM-Trainer : branche development accessible (pas sly/development); feature/user-first-experience inventaire matériel versionné et association profils; acquisition sous contrôle humain et studio interactif | Commits 2026-12-05, tête a9f8a1238f097a61f00a8c2b2d3081c8ccd5e4b7; constat GitHub, pas de tests exécutés ni validation export | https://github.com/sly76690/ParaNAM-Trainer/commit/a9f8a1238f097a61f00a8c2b2d3081c8ccd5e4b7 ; https://github.com/sly76690/ParaNAM-Trainer/commit/e756a8874a060b8b46bb685f7f7962d07fd78b08 ; https://github.com/sly76690/ParaNAM-Trainer/commit/ab44055a823ed62fd44db5a559181487167cc40d | SlyTrainer : terminer et stabiliser en priorité; SlyRig/SlyDAW : envisager réutilisation des identifiants/profils après stabilisation, sans refonte actuelle |

Contrôles 2026-12-06 : page officielle https://sonulab.com/stompstationpro/ affiche toujours PRO 2.5.3 et VoidX-Control 4.4 requis; firmware installé SLY 2.5.3 déclaré le 04/12. Pas de nouvelle annonce firmware/DSP/PNAM identifiée sur cette page. Spécification https://www.voidxdevteam.com/voidx-control/voidx-protocol/ consultée, pas de nouvelle extension PNAM explicite. voidx-public-app dernière tête dfc36c4f94b49704478b672a654d8e00349785c5 (2025-06-20); Cardinal252 tête 8c61aec83262eb93d8e865afc35d79e50b6dc38a, aucune issue retournée. ParaNAM-Trainer aucune release retournée. Aucun test matériel ni compilation. Priorité utilisateur : terminer SlyTrainer avant SlyRig, veille documentaire uniquement.
