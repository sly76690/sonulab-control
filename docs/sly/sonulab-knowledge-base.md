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
