DicingSplicing
==============

A simple video editor for short videos: Telegram circles, Reels, Shorts, TikTok.
https://github.com/Ma11doror/DicingSplicing

Run dicing_splicing.exe. Nothing has to be installed: everything it needs is in this folder.

First start
-----------
Windows may say it protected your PC: the program is not signed. Choose "More info", then
"Run anyway".

A project is one file, NAME.dspr, wherever you save it, and it saves itself as you work. The
frames the editor prepares for playback, and the larger ones of Preview Quality High, are in
%LOCALAPPDATA%\DicingSplicing\cache, and the videos downloaded by link in Videos\DicingSplicing:
Settings shows both, and how much space the frames take. A double click on a .dspr file opens it
in the editor, which tells Windows so itself for your account; Settings, Project files, can do it
again.

Press F1 in the editor for the list of keys.

In this folder
--------------
dicing_splicing.exe            the editor
ds-tool.exe                    makes and changes projects from the command line, for scripts and agents
ds-tool.md, project-file.md    how to use ds-tool; the project file, for what ds-tool does not do
dicing_splicing-link.exe       plugin: videos by link (YouTube, song.link and others)
dicing_splicing-telegram.exe   plugin: sends a finished video to Telegram
dicing_splicing.pdb            names for the error reports
ffmpeg.exe, ffprobe.exe        FFmpeg: reads and writes video (ffmpeg-LICENSE.txt, ffmpeg-README.txt)
yt-dlp.exe                     downloads by link, when it is here
LICENSE.txt, NOTICE.txt        the editor's license: Apache License 2.0
THIRD-PARTY-LICENSES.txt       the licenses of the libraries built into the programs

If videos by link stop downloading, update yt-dlp: run "yt-dlp.exe -U" in this folder. A yt-dlp
installed separately (winget install yt-dlp.yt-dlp) is used before the one here.

Scripts and AI agents
---------------------
ds-tool.exe lays recordings out in a project from the command line: "ds-tool help" lists its
commands, and ds-tool.md tells how to use it, with a request to give an AI agent. While the
editor has a project open, ds-tool leaves it alone: close the project in the editor first.

Telegram
--------
Sending to Telegram needs your own bot and channels, in a credentials.json next to
dicing_splicing-telegram.exe; the README on GitHub shows how to write it. Without it everything
else works, export to a file too.

Problems
--------
If the editor closes on an error, it writes a report to %APPDATA%\DicingSplicing\logs. Please
attach it to an issue on GitHub, with the steps that led to it.
