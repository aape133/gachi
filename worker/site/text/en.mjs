// The site's words in English (the same keys as ko.mjs: test/pages.test.js).
export default {
  lang: 'en', locale: 'en_US', base: '/en/', og: '/img/og-en.png', currency: 'USD',
  readme: 'README_en.md', features: 'FEATURES_en.md',
  title: 'gachi - Separate rooms, one band',
  description: 'gachi is a Windows app for jamming with others over the internet. Your sound goes straight to the people in the room, never through a server. Free and open source (GPLv3).',
  about: 'An app for jamming with others over the internet. Your sound goes straight to the people in the room, never through a server.',
  alternateName: '가치',

  skip: 'Skip to the content',
  home: 'gachi home',
  navLabel: 'Menu',
  navFeatures: 'Features', navStart: 'Get started', navDocs: 'Docs',
  theme: 'Switch between light and dark', language: 'Choose a language',
  download: 'Download',

  h1: ['Separate rooms,', 'one band'],
  lead: 'gachi is an app for jamming with others over the internet. What you play goes straight to your friends’ headphones, never through a server.',
  downloadWin: 'Download for Windows', openDocs: 'Read the docs',
  latest: 'Latest version', needs: ['Windows 10 / 11 (64-bit)', 'ASIO® audio interface'],
  send: 'Send the link to your PC', sent: 'Link copied',
  phone: 'gachi runs on a Windows PC. Send yourself the link and download it there.',
  motion: 'Pause the motion', motionOn: 'Resume the motion',

  viewsLabel: 'Choose a view of the app',
  views: {
    mixer: ['Mixer', 'The mixer view of a gachi room: eight people side by side in columns, each with a latency figure, a level meter and a volume fader'],
    list: ['List', 'The list view of a gachi room: eight people stacked in rows, each with a name plate, a level meter and a volume slider'],
  },

  facts: [
    ['16', 'people', 'can play together in one room'],
    ['16 / 24', 'bit', 'uncompressed sound, sent as it is'],
    ['P2P', '', 'sound that never goes through a server'],
    ['VST®3', '', 'plugin for the DAW you already use'],
  ],

  pathTitle: 'What you play arrives right away',
  pathLead: 'When you play apart, delay is what you notice first. gachi keeps the path your sound takes short, and puts a number on the delay that’s left.',
  direct: {
    title: 'Your sound skips the server',
    text: 'The PCs of the people in the room send sound straight to each other. The connection server only helps you find each other at the start. Sound and chat never pass through it.',
    more: 'How connections work',
    server: 'Connection server', serverNote: 'only introduces you',
    people: [['Alex', 'Guitar'], ['Mia', 'Vocals'], ['Leo', 'Bass'], ['Chloe', 'Drums']],
    alt: 'Four people’s PCs joined directly to each other, with the connection server standing apart',
  },
  delay: {
    title: 'See where the delay comes from',
    text: 'For each person, the delay is split into their device, the network, the buffer and your device. The buffer follows the connection and settles on the smallest size that doesn’t drop out.',
    more: 'How to read the latency',
    who: 'Mia', path: 'Vocals · P2P direct', good: 'good',
    rows: [['Their input (device)', 2.4], ['Network (one way)', 6.1], ['Jitter buffer', 4.0], ['My output (device)', 2.3]],
  },
  lock: {
    title: 'Only the room can hear you',
    text: 'Sound and chat are encrypted end to end. Post-quantum cryptography (ML-KEM-768) goes into the keys, and room passwords are never sent to the server.',
    more: 'More on security',
    code: 'Security check code', note: 'If everyone sees the same numbers, no one is listening in between.',
  },

  roomTitle: 'Meet by code, play to one beat',
  roomLead: 'From creating a room to recording, it all happens in one window.',
  code: {
    title: 'One code gets you in',
    text: 'Send a 6-character code, an invite link or a QR code, whichever is handy. A friend’s room on the same router shows up on your home screen.',
    label: 'Room code',
  },
  metro: {
    title: 'A metronome for the whole room',
    text: 'Turn it on and everyone in the room hears the same beat. It can count you in for one or two bars first.',
    label: 'Metronome',
  },
  record: {
    title: 'A recording for each person',
    text: 'You get one WAV or FLAC file per person. You can also save the mix, just as you heard it.',
    files: ['01 Mia (Vocals)', '02 Leo (Bass)', '03 Chloe (Drums)', 'Mix'],
  },

  dawTitle: 'Stay in your DAW',
  dawText: 'Put the gachi VST®3 plugin at the very end of a track and jam with the sound that comes out of your amp and effects. Your friends’ sound comes in at the same spot, and no delay is added to the DAW.',
  getVst: 'Get the VST3 plugin', howVst: 'How to use it',
  dawTrack: 'Guitar track', dawSlots: ['Amp', 'Delay', 'Reverb'], dawOut: 'You, to the room', dawIn: 'Your friends, to the DAW',
  dawAlt: 'gachi in a narrow window with the list view: six people, one row each, with a level meter and a volume slider',

  startTitle: 'Three steps to your first jam',
  steps: [
    ['Install', 'Run the installer, then pick your audio interface in Settings.'],
    ['Create a room', 'Create a room and send the code or the invite link to your friends.'],
    ['Play', 'When they enter the code and join, you hear each other right away.'],
  ],
  needTitle: 'What you need',
  need: [
    'Windows 10 / 11 (64-bit)',
    'An audio interface with an ASIO driver. If you use gachi with a DAW, the DAW handles the device.',
    'A wired connection is best. Bigger rooms need plenty of upload speed.',
  ],

  docsTitle: 'The details are in the docs',
  docsLead: 'How the app works, topic by topic: rooms and sound, connections, security, recording.',
  docsAll: 'Open the docs',

  faqTitle: 'Common questions',
  faq: [
    ['How much delay is there?', ['It depends on the distance, your internet and your audio devices. Within the same city and on wired internet, it’s short enough to play in time with each other. The app splits the delay for each person, so you can see what to improve.']],
    ['Is it really free?', ['Yes. There are no ads, and the source of the app, the plugin and the connection server is all on GitHub.']],
    ['Do I need an ASIO audio interface?', ['Yes. gachi plays and records through an ASIO driver. When you use it with a DAW through VST link, it uses the device you picked in the DAW.']],
    ['I can’t connect to a friend', ['gachi connects you directly, with no relay server. If both of you are on mobile hotspots, or on a network that blocks direct connections, such as at work or school, it may not connect. The app then tells you why and what to try.', 'If your router has no UPnP, turn on Fixed port in Settings and forward that port on your router.']],
    ['A warning appears when I install it', ['That’s because the installer is not code-signed. In the “Windows protected your PC” window, click More info → Run anyway. Download the installer only from the GitHub releases.']],
    ['How is my privacy handled?', ['Sound and chat travel encrypted and never pass through the server. The connection server only introduces you at the start and doesn’t store who connected.', 'The app never shows other people’s IP addresses. But to send sound straight to each other, the PCs need each other’s address, so someone using a network analysis tool could see the IP addresses of the people in the room. Keep this in mind when you play with people you don’t know.']],
  ],

  endTitle: 'This week, rehearse from home',
  endText: 'Create a room and send your friends the code. That’s all it takes.',
  footApp: 'App', footDocs: 'Help', footProject: 'Project',
  vst: 'VST3 plugin', releases: 'All releases', privacy: 'Privacy', license: 'License (GPLv3)', thirdParty: 'Open source we use',
  disclaimer: 'gachi is free software provided “as is” under the GPLv3, without any warranty. You use it at your own risk and are responsible for how you use it. Keep backups of the recordings that matter to you.',
  sample: 'The names, codes and figures in the pictures are examples.',

  docTitle: 'gachi docs',
  docPageTitle: 'Docs - gachi',
  docDescription: 'How to install gachi, and how its rooms, sound, latency, connections, security, VST3 plugin and recording work.',
  docLead: 'How gachi works, from installing it to connections, security and recording. Settings take effect as soon as you change them; the few that don’t are noted.',
  docToc: 'Contents',
  docGroups: ['Start', 'Features', 'Good to know'],
  docSummary: { start: 'From installing to your first room', warning: 'The unsigned installer and antivirus warnings', privacy: 'What is stored, and what never is' },
  docSource: 'See the original on GitHub',
};
