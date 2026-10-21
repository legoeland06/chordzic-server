# chordZIC V2 — Guide de l'utilisateur

**Transformez une grille d'accords en arrangement complet : lecture, pistes,
export PDF / WAV / MIDI.**

Ce guide s'adresse aux musiciens, pas aux développeurs. L'installation
automatique et l'aide intégrée à l'application couvrent le reste.

---

## 1. Ce qu'il vous faut

- Un PC **Windows 10 ou 11** (64 bits).
- **Recommandé** : un clavier MIDI (clavier numérique avec prise MIDI/USB,
  ex. Roland) pour jouer, insérer des accords et enregistrer. L'application
  fonctionne aussi à la souris et au clavier d'ordinateur.
- Le pack chordZIC (fourni) contient **tout** : l'application, le moteur de
  synthèse (FluidSynth) et la banque de sons (SoundFont). Aucune installation
  supplémentaire n'est nécessaire.

## 2. Installation et premier lancement

1. Dézippez le pack `chordzic-windows-…` dans un dossier de votre choix
   (ex. `C:\chordzic`).
2. Double-cliquez sur **`chordzic.bat`**.
   - Une fenêtre noire s'ouvre (c'est normal : c'est le serveur local) puis
     votre navigateur s'ouvre sur `http://localhost:4000`.
3. Pour arrêter : double-cliquez sur **`chordzic-stop.bat`** (ou fermez la
   fenêtre noire).

> 💡 L'application tourne **en local sur votre machine** : rien ne part sur
> Internet, vos grilles restent chez vous.

## 3. Premier contact avec l'écran

- **Le piano** (dans le panneau supérieur) : 88 touches, cliquables.
  En vue 🎼 Live comme en 🎹 Piano, les touches s'illuminent en direct quand vous jouez.
- **La grille d'accords** : zone de texte où s'écrit la chanson (accords +
  structure).
- **La barre de contrôle** : lecture, tempo, signature, style, export.

## 4. Une seule application, trois vues

Le panneau supérieur propose **trois vues** (le reste de l'écran — grille,
pistes, transport — est commun) :

### 🎼 Vue Live — saisir une grille au clavier
1. Jouez un accord sur votre clavier MIDI (ou cliquez sur le piano) :
   **l'accord est reconnu et affiché en grand**.
2. Cliquez sur l'accord affiché (ou validez) pour l'**insérer dans la grille**.
3. Enchaînez : la grille se construit mesure après mesure.

### 🎹 Vue Piano — insérer dans une piste
- L'accord reconnu est inséré en **notes** dans la piste sélectionnée.
- Le piano suit la piste jouée : les notes s'illuminent au fur et à mesure.
- Idéal pour répéter un arrangement, travailler une partie, ou jouer par-dessus
  l'accompagnement (le clavier fait sonner l'instrument de la piste).

### 🎚 Vue Mixer
- Réglage des pistes : nom, instrument, volume, MUTE, effets.

## 5. Écrire une grille : la notation

La grille est un texte simple, une ligne = une mesure (ou une partie du texte).

```
<Titre>Ma chanson
<Couplet>
C  G  Am  F
F  C  G  G
<Refrain>
C  G  Am  F
```

- **Balises de structure** : `<Titre>`, `<Intro>`, `<Couplet>`, `<Refrain>`,
  `<Pont>`, `<Final>`, `<Changement>`, `<Interlude>`, `<Lyrics>`. Leur contenu
  est reconnu automatiquement (et mis en forme dans le PDF) ; elles portent
  aussi les transitions (fill/crash) et la densité de jeu par type de section.
- **Annotations** : plages `<TAG>…</TAG>` ou instructions `** TAG` — FILL,
  BREAK, DRUMS ONLY, NO DRUMS, BUILD, DROP, SHOT, SOLO, VAMP, STAB, RIFF,
  GIMIC, WB, mutes (`CUT LEAD`, `CUT BASS`…), réactivations (`LEAD ON`…),
  isolations (`BASS ONLY`, `NAPPES ONLY`…), styles locaux (`<REGGAE>`,
  `<JAZZ>`, `<SALSA>` ± `DRUMS`/`BASSE`, suffixe `T`/`B`), transposition
  (`** Transpo +4`) et dynamique (`DOUX`, `MEZZO`, `FORT`, `FF`, `CRESC`,
  `DIM`…).
- **Répétition** : `C x2` ou `C x3` = jouer l'accord plusieurs fois.
- **Commentaires** hors balises : ils n'interfèrent pas avec la lecture.
- Une ligne avec une balise = texte de section ; une ligne sans balise =
  accords.

> ✨ Pendant la saisie, la complétion aide : tapez `<` pour voir les balises
> disponibles ; les balises ouvrantes se ferment toutes seules.

## 6. Écouter son arrangement

1. Renseignez **tempo** et **signature** (ex. 120 BPM, 4/4 — ou 7/8 si vous
   aimez les défis).
2. Choisissez un **style/groove** (reggae, jazz, binaire/ternaire…).
3. Appuyez sur **Lecture** : chordZIC génère l'arrangement complet —
   **Lead, Basse, Nappes, Batterie, Accents et Percussions** — et le joue.

Chaque écoute peut être **différente** (humanisation, variations) : c'est un
arrangeur, pas un métronome. Le champ « seed » permet de retrouver une écoute
précise.

## 7. GraphChord — composer au clic (vues 🎼 Live et 🎹 Piano)

Le bouton **🕸️** ouvre le graphe d'accords :
- Molette **↑** sur un accord = zoom + variantes (Cm → Cm7, Cm6, Cm9, Cm11…).
- Molette **↓** = revenir.
- **Clic** sur un accord = il est inséré dans la grille.
- **Survoler** un accord 4 s = pré-écoute (il joue 4 mesures de cet accord).

## 8. Les 64 pads

Les pads déclenchent accords et boucles. Un **groupe** de pads démarre
vraiment simultanément (pratique pour les nappes et les gros murs de son).

## 8 bis. 🥁 Le kit de batterie perso

Le bouton **🥁 Kit** ouvre un éditeur où vous importez **vos propres
échantillons** (wav, mp3, ogg, flac, m4a, aiff) et les mappez sur les pads
MIDI (grosse caisse, caisse claire, charley, cymbales, toms, percussions).
Chaque pad se règle (gain, pan, accordage, boucle, choke, sensibilité à la
vélocité, départ, reverse). Pendant la lecture, la batterie est jouée par le
navigateur (le kit suit le morceau et respecte le mixeur) et il est mixé aux
exports.

- **➕ Nouveau kit** : repart d'un kit **vierge**. **📑 Dupliquer** : copie le kit
  courant (mapping **et** échantillons) sous un nouveau nom.
- **Un kit PAR piste** : dans le **Mixer**, chaque piste de percussion (Drums,
  Percus…) a son **sélecteur de kit** et un bouton **🥁** qui ouvre l'éditeur
  **pour cette piste**. Vos anciennes grilles sont migrées (leur kit s'applique
  à toutes leurs pistes de percussion).

## 9. Exporter

- **PDF** : une partition/grille propre et colorée (rubriques par section,
  accords assortis), prête à imprimer ou à partager.
- **WAV** : votre arrangement rendu en fichier audio (pour l'écoute hors-ligne,
  la démo, l'enregistrement).
- **MIDI (SMF)** : l'arrangement en fichier `.mid` — bouton **🎼** de la barre
  d'outils. **Multi-pistes** (une piste par piste du projet, nommée) ou **piste
  par piste** ; le fichier reprend le tempo, la signature, les programmes et les
  niveaux, prêt à rouvrir dans un séquenceur.

## 10. Sauvegarder ses grilles

- **Save** : enregistre la grille courante (fichiers `.json` dans le dossier
  de l'application).
- **Load** : recharge une grille sauvegardée.
- **Import/Export** : échange de fichiers.

### 🎛 Presets de session

Le bouton **🎛** (à côté de Load) mémorise la **session** : **kit de batterie de
chaque piste**, **instruments**, **pattern**, **groove**, **walking**,
**variabilité reggae**, **FX** et **volumes** — tout sauf le morceau lui-même.

- Choisissez un preset d'usine (**Reggae Cool**, **Jazz Trio**, **Rock**) ou un
  des vôtres, puis cliquez **Appliquer** : les pistes sont régénérées dans ce
  style. Votre grille et vos notes restent intactes, et les pistes absentes du
  preset sont conservées.
- « Enregistrer la session courante » crée votre propre preset (« Reggae
  Cool », « Jazz Trio »…), réutilisable sur n'importe quel projet.

## 11. 🎙️ Pistes audio — enregistrer un instrument

Les pistes audio enregistrent ce que vous jouez sur le clavier branché (ex.
**Roland FP-60X en USB**, qui est aussi une interface audio : le son du piano
arrive au PC par le même câble, 24 bits).

### Créer une piste audio
- Onglet **Mixer** → **➕ Piste** → **🎙️ Piste audio** (ou bouton **➕ Piste
  audio** de la barre « 🎙️ Entrée »). La piste apparaît **vierge** sous les
  pistes MIDI, avec sa lane et sa colonne dans le mixeur.

### Enregistrer (le ● alterne avec ■ STOP)
- **Pendant la lecture** : le ● déclenche la capture **à la volée**, sans
  précompte, le morceau continue.
- **À l'arrêt** : 4 clics de décompte puis le morceau démarre au **1er temps
  de la mesure en cours** (play-along) pendant que vous jouez.
- Pendant la prise, la **waveform se dessine en direct** (bloc ambre).
- À l'arrêt, la prise est **ajoutée en bloc** sur la piste (les prises
  précédentes restent), encodée en **WAV 24 bits** et sauvegardée avec la
  grille (`~/ChordZIC/audio/`).

### Éditer un bloc
- **Glisser** = déplacer · **bords** = réduire/élargir (le contenu coupé
  reste disponible) · clic = **✂️ Couper** au playhead ou **🗑 Supprimer** le bloc.

### Barre « 🎙️ Entrée » (réglages)
- **Source** : Roland par défaut (persistée). Vu-mètre : zone cible des
  crêtes **−18/−6 dBFS** (saturation rouge). AGC coupé.
- **Latence** ±5 ms : compensation du délai matériel (USB/PipeWire) — régler
  jusqu'à ce que la waveform soit calée sur la grille (zoom).
- **Gain** 0-24 dB + case **Norm.** (crête −1 dBFS) : appliqués à l'arrêt de
  la prise (la capture reste brute — pas de saturation).

## 12. Le son : brancher son clavier

- L'application parle à votre clavier en MIDI (reconnaissance des accords,
  illumination, écho du son des pistes).
- Le **moteur live** choisit ce que vous entendez en jouant :
  - le son de votre clavier (thru),
  - un instrument logiciel (FluidSynth, banque GM),
  - un preset Surge XT si installé.
- Le badge 🎛️ en haut du panneau piano affiche le son actif ; un clic change
  d'instrument.

## 13. Dépannage rapide

| Problème | Solution |
|---|---|
| La fenêtre noire se ferme tout de suite | Vérifiez que rien n'occupe déjà le port 4000 ; relancez `chordzic.bat`. |
| Pas de son | Vérifiez le volume Windows et le badge 🎛️ (moteur live actif) ; le clavier doit être branché en MIDI/USB. |
| Le clavier ne répond pas | Rebranchez-le, vérifiez qu'il est allumé et sur le bon port USB ; utilisez le bouton de reconnexion de l'application. |
| Le navigateur ne s'ouvre pas | Ouvrez manuellement `http://localhost:4000`. |
| Une grille chargée semble incomplète | Utilisez **Load** (charge le document complet), pas l'aperçu de la liste. |

## 14. L'aide intégrée

L'application contient une **aide complète** (bouton d'aide dans l'interface) :
modes, notation, GraphChord, percussions, grooves, liaison clavier. Si un doute
subsiste, elle est plus à jour que ce guide.

---

*chordZIC V2 — Logiciel propriétaire © 2026 Eric Bruneau. Licence d'utilisation
personnelle incluse avec l'achat (voir LICENCE).*
