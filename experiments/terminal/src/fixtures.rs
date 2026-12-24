//! Synthetic terminal output. No real program, cluster, or user data.

/// Demo screen. The `|` on the four alignment lines sits at column 20 when
/// wide and combining characters take their expected widths.
pub const DEMO: &[u8] = concat!(
    "\x1b[?2027h", // grapheme clustering, as the Ghostty app enables by default
    "Kybernetra terminal lab (synthetic output)\r\n",
    "\x1b[31mred\x1b[0m \x1b[32mgreen\x1b[0m \x1b[1mbold\x1b[0m \x1b[4munderline\x1b[0m\r\n",
    "ascii               |\r\n",
    "สวัสดี ที่นี่             |\r\n",
    "漢字かな            |\r\n",
    "👩‍💻 ✅               |\r\n",
    "┌──────┐\r\n",
    "│ box  │\r\n",
    "└──────┘\r\n",
)
.as_bytes();
