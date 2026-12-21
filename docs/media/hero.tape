# deterministic dark OLED CLI hero capture for hrns.
# run via `make media` (seeds local fixture workspace and mock OpenAI server).

Set Shell "bash"
Set Width 1280
Set Height 800
Set FontSize 18
Set Padding 28
Set WindowBar Colorful
Set BorderRadius 14
Set Margin 0
Set Framerate 30
Set TypingSpeed 40ms
Set Theme { "name": "khimaros-oled", "black": "#09090b", "red": "#f87171", "green": "#4ade80", "yellow": "#fbbf24", "blue": "#60a5fa", "magenta": "#c084fc", "cyan": "#22d3ee", "white": "#ececee", "brightBlack": "#52525b", "brightRed": "#fca5a5", "brightGreen": "#86efac", "brightYellow": "#fde68a", "brightBlue": "#93c5fd", "brightMagenta": "#d8b4fe", "brightCyan": "#67e8f9", "brightWhite": "#ffffff", "background": "#09090b", "foreground": "#ececee", "selection": "#232329", "cursor": "#ececee" }

Hide
Type 'export HOME="$HRNS_MEDIA_HOME" PS1="\n$ "'
Enter
Type "clear"
Enter
Sleep 300ms
Show

Type "hrns --list-agents"
Enter
Sleep 800ms

Type 'echo "explain quicksort in one sentence" | hrns'
Enter
Sleep 1200ms

Type 'echo "summarize README.md" | hrns reviewer'
Enter
Sleep 1200ms

Screenshot docs/media/hero.png
Sleep 200ms
