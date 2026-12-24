<p align="center">
  <img src="docs/logo.png" alt="Kofu" width="128" height="128">
</p>

<h1 align="center">Kofu</h1>

Mine Japanese from everything. Kofu is a player for video, manga, visual novels and music, with a Japanese dictionary and flashcards built in. Tap a word wherever it appears, look it up, and turn it into a card with the sentence, a picture and the audio from where you found it. It runs on iPhone and iPad.

<p align="center">
  <img src="docs/screenshots/video.jpg" alt="Video with Japanese subtitles" width="160">
  <img src="docs/screenshots/manga.jpg" alt="A word looked up in a manga" width="160">
  <img src="docs/screenshots/visual-novel.jpg" alt="A visual novel with its lines" width="160">
  <img src="docs/screenshots/music.jpg" alt="Music" width="160">
  <img src="docs/screenshots/study.jpg" alt="Studying a card" width="160">
</p>
<p align="center"><sub>Watch, read, play and listen, then study the words you mined.</sub></p>

## What's inside

**Video.** Watch shows and films with Japanese subtitles, from sources you add (Stremio-style add-ons). Tap a word in the subtitles to look it up. A card made from it keeps the line, a screenshot and the audio clip of that moment.

**Manga.** Read manga from Japanese sources (Aidoku). Kofu finds and reads the text on the page itself, on the device, so every speech bubble can be tapped and looked up.

**Visual novels.** Play Japanese visual novels made with KiriKiri, NScripter or TyranoScript, downloaded from a catalog of free games. The game's text can be looked up as you read, and lines can be mined like subtitles.

**Music.** Play songs from YouTube Music with synced lyrics, and look up and mine words from the lyrics.

**Mining.** Your cards, Anki style:
- Decks are made for you per episode, chapter, game or song, and you can make your own decks and cards.
- Each card has the word, its reading and meaning, the sentence, a picture, the word's pronunciation and the original audio.
- Reviews are scheduled with FSRS (Again, Hard, Good, Easy), and the deck to study next is picked for you.
- Browse and edit every card.
- On iPhone, review notifications through the day: open one to see the back, hear the audio and grade the card right there.

**Ask AI.** Get a sentence or a page explained, with your own API key.

## Syncing cards between devices

Your cards can follow you across devices through iCloud Drive. No server is involved.

On each device, go to **Mining → ⚙ → Sync → Folder** and pick **iCloud Drive**. Kofu keeps its files in a `Kofu` folder there. iOS asks for permission once per device.

Every device then has the same decks and cards: study or add cards on one, and the others get the changes, even if you used two devices at the same time. Shared: cards, decks, study progress, card pictures and audio, and the deck you're studying. Downloaded games, manga, music and settings stay on each device.

## Built with

Kofu plays visual novels with forks of [KrKr2](https://github.com/merongivian/krkr2) (KiriKiri) and [OnscripterYuri](https://github.com/merongivian/OnscripterYuri) (NScripter), adapted to run inside the app on iOS.

## License

Kofu is free software under the GNU General Public License v3.0 or later (see [LICENSE](LICENSE)).
