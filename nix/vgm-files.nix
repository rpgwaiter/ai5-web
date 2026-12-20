# Pinned VGMRips pack: YU-NO (Kono Yo no Hate de Koi o Utau Shoujo, élf,
# 1996) for NEC PC-9801 — the game's 89 music tracks as VGM rips of the
# OPNA (YM2608 + SSG) chip music its sound driver plays.
#
# Source: https://vgmrips.net/packs/pack/kono-yo-no-hate-de-koi-wo-utau-shoujo-yu-no-nec-pc-9801-opna
# (The archive.org "yu-no-pc9801" item holds the PC-98 *disk images*, not
# VGMs; the rips live on VGMRips.) The game zip is a flake=false input;
# these 89 tracks instead stay per-track fixed-output fetches pinned by
# hash: only the hashes are committed, the ~15 MB of rips download at
# eval/build time and are gunzipped into $out as plain .vgm files. Nothing
# copyrighted is committed.
#
# Generated 2026-12-20 from the pack listing; to refresh, re-download the
# pack and recompute the hashes (`nix hash file` on each .vgz).
{ pkgs }:

let
  base = "https://vgmrips.net/packs/vgm/Computers/NEC/Kono_Yo_no_Hate_de_Koi_wo_Utau_Shoujo_YU-NO_%28NEC_PC-9801%2C_OPNA%29";

  # Output name (decoded), download path (as VGMRips encodes it), hash —
  # in pack order.
  files = [
    { name = "01 Prologue.vgm"; path = "01%20Prologue.vgz"; hash = "sha256-Qa5UDKjt6ildkLFFlRZ8Hx6jGES3YDSgjtn+l8HdV4A="; }
    { name = "02 Reminiscence.vgm"; path = "02%20Reminiscence.vgz"; hash = "sha256-OhOAm6ot3Trl2TTqPh+jvDGGXHussNB9nyJvvn/lleA="; }
    { name = "03 Movement 1.vgm"; path = "03%20Movement%201.vgz"; hash = "sha256-/adJW5qnwLQ4lCx5ucx0iOZ/2niNJTSirze82nsPlbI="; }
    { name = "04 Memories.vgm"; path = "04%20Memories.vgz"; hash = "sha256-j0ZWv0Mz4HauQDh1N0Qy2yXPzas/uGDrbFT9RiA5XRE="; }
    { name = "05 Girl.vgm"; path = "05%20Girl.vgz"; hash = "sha256-cvpkNQZIrGz1Hh9gFbi0weGQDjeFC2pJNN7UMMeY9mw="; }
    { name = "06 Hearth.vgm"; path = "06%20Hearth.vgz"; hash = "sha256-V5Ym5KuK9rO2ne41rPNMY4c+ke/0ibkJJWnnxJaLknU="; }
    { name = "07 Ayumi.vgm"; path = "07%20Ayumi.vgz"; hash = "sha256-c5u6rSpaoj9FJOe8t7lPd/zsg5Uz3aWbBoliMfJjBh8="; }
    { name = "08 Yuuki.vgm"; path = "08%20Yuuki.vgz"; hash = "sha256-yDPYDlDe7DVIholghc2QXsx4zua9S4EEqfsCtunIl0U="; }
    { name = "09 Omen.vgm"; path = "09%20Omen.vgz"; hash = "sha256-zdK/RuGGDjk/gJJF3H55yM7bFQqLwR9FoJBC40KrT3g="; }
    { name = "10 Mizuki.vgm"; path = "10%20Mizuki.vgz"; hash = "sha256-ZqF3UVfaVT4HUSspTG9XqOIapXmTutzJqQw8kh7Rdpw="; }
    { name = "11 Movement.vgm"; path = "11%20Movement.vgz"; hash = "sha256-0VVrtI4wZgxcHUiqw3PuQNt/8iV/G312r535ZwmF/5k="; }
    { name = "12 Fate.vgm"; path = "12%20Fate.vgz"; hash = "sha256-MmkcOBtPWmMfIVf/ZTCCfUJTMRtv/5QaULRyQdP2EQM="; }
    { name = "13 Fate (Version B).vgm"; path = "13%20Fate%20%28Version%20B%29.vgz"; hash = "sha256-EzLfwExus3EEpRx4lp8JerbOejZ6hhFlGe9uT3hRlTk="; }
    { name = "14 Activation.vgm"; path = "14%20Activation.vgz"; hash = "sha256-0xHyZa16vuIdWhgpXFhFomJMtvV5bzwcpxBTYJavPPk="; }
    { name = "15 Sword Cape.vgm"; path = "15%20Sword%20Cape.vgz"; hash = "sha256-GSmEApUbU3RDhKry39779AB++FBVZZ00Ptk2B6gGul8="; }
    { name = "16 Home.vgm"; path = "16%20Home.vgz"; hash = "sha256-//uglUCLEwJJIaCxSjQr6T6V1yQPcFK7U8S93jLrVvU="; }
    { name = "17 Mio.vgm"; path = "17%20Mio.vgz"; hash = "sha256-69ZvsTZWrqa8ahM0ITjXp7do9Y9BGe+x++Cz1CtHlK4="; }
    { name = "18 Illusion.vgm"; path = "18%20Illusion.vgz"; hash = "sha256-IcLfG6gXToFtNSTwxBSz2+TeT0LYUJ70szZkc21YmsA="; }
    { name = "19 Suspiciousness 1.vgm"; path = "19%20Suspiciousness%201.vgz"; hash = "sha256-Sb+CUWZGIXZgCdgtoJzPvHKBXGs6pknYaxZD/e1mwdw="; }
    { name = "20 Suspiciousness 2.vgm"; path = "20%20Suspiciousness%202.vgz"; hash = "sha256-wV1JYDboM8KmcCrDAJpm/+2x2VMXvVBvy12jgfHbjSs="; }
    { name = "21 Opening.vgm"; path = "21%20Opening.vgz"; hash = "sha256-HkWugsoz2qYmcCshNaDLguOOqRE0zO2lmObzT7mHaFE="; }
    { name = "22 Remains.vgm"; path = "22%20Remains.vgz"; hash = "sha256-Ovn3r0jBYXFQWpW/GiH2vHcpem/PFQNUJ8U+wvPUI20="; }
    { name = "23 Bonds.vgm"; path = "23%20Bonds.vgz"; hash = "sha256-Us3F2Y74kw2q/l05Dwy1ReC3n5HAqL6PzZpW0NGgg10="; }
    { name = "24 Nostalgia.vgm"; path = "24%20Nostalgia.vgz"; hash = "sha256-u93le1dgRnkJ0XfHctir4NynU0R6EDL2HYqDcsfQ1eM="; }
    { name = "25 Kanna.vgm"; path = "25%20Kanna.vgz"; hash = "sha256-UpqCqMRSbC+ee0oTQqy+dcZ6Fz2V6kRJUCCMG9mDHz8="; }
    { name = "26 Impatience 1.vgm"; path = "26%20Impatience%201.vgz"; hash = "sha256-nNJDjVXgjrhy9b19Rd5+ka8fReScwcZrm15iMEwNkFw="; }
    { name = "27 Impatience 2.vgm"; path = "27%20Impatience%202.vgz"; hash = "sha256-lrho8cGAfhIJq9IXIg03mz0wd0uYL+xXUenospLpHQo="; }
    { name = "28 Crisis.vgm"; path = "28%20Crisis.vgz"; hash = "sha256-uzL1D/Kry9gZrQ+LAIgTUi8IJsSgUOT+fiew/G8JsPE="; }
    { name = "29 Elly.vgm"; path = "29%20Elly.vgz"; hash = "sha256-x6hJnAIJN/JYmJQQX0XkT9diU6K2bPE/QmFBZfdnzd4="; }
    { name = "30 Affection.vgm"; path = "30%20Affection.vgz"; hash = "sha256-U9cjHstBnrBZNNJlpewD233nrTr7OnG5yf/ENW3JeQM="; }
    { name = "31 Peep.vgm"; path = "31%20Peep.vgz"; hash = "sha256-dgJHmj4HZKKtq7FDkoK/7Jp1zvdPzIabdprtMzoH9Xc="; }
    { name = "32 solution.vgm"; path = "32%20solution.vgz"; hash = "sha256-de0gsjQWixmyApW12nPfugcaSsmCK5FUxuSCkrTprWs="; }
    { name = "33 FANKY TANG.vgm"; path = "33%20FANKY%20TANG.vgz"; hash = "sha256-Rq67AludgaKphxhQEYTfIcuXY0qoom1OmcyRXbyyWPc="; }
    { name = "34 Manifestation.vgm"; path = "34%20Manifestation.vgz"; hash = "sha256-hcfDnayQucfuhJNYR7gTwg1OOWWOH9AApSmTGUHenqE="; }
    { name = "35 Fear.vgm"; path = "35%20Fear.vgz"; hash = "sha256-KRU1ShZ9Puum8i8cYVjvPdODRswdSbRMlHSOVlSRAK4="; }
    { name = "36 YU-NO.vgm"; path = "36%20YU-NO.vgz"; hash = "sha256-OQ6zA1/lDUOdAbnuzQjeXdOoUILcwKGjNadtBo7Y8S4="; }
    { name = "37 YU-NO (Version B).vgm"; path = "37%20YU-NO%20%28Version%20B%29.vgz"; hash = "sha256-r/OUaGzc5PA35xWGszu1/93GXrlvZbbm5qlwBYxJukc="; }
    { name = "38 Enigma.vgm"; path = "38%20Enigma.vgz"; hash = "sha256-3lweHxr8IzoZ+m05+jeS5lNJ4JDENKBdeipJIlgAbsw="; }
    { name = "39 Sorrow.vgm"; path = "39%20Sorrow.vgz"; hash = "sha256-0eJ7E91rBmLlsAyzC3gYuUx4ZxmeXLU8fFzjOSz8mE8="; }
    { name = "40 Love 1.vgm"; path = "40%20Love%201.vgz"; hash = "sha256-oh/Na2ZzaFbqAPt6mBUgjZlJcPyK9SrsUqeVb/cnwG4="; }
    { name = "41 Love 2.vgm"; path = "41%20Love%202.vgz"; hash = "sha256-T+Hq9eIknTblVSWkgHcju3BGqa+iEZcKg6b1YSZ5UqU="; }
    { name = "42 Sudden Change.vgm"; path = "42%20Sudden%20Change.vgz"; hash = "sha256-bL8alWToDMqs4VZV6sfe58/YRv9HwBhXZIop3rSExIo="; }
    { name = "43 Search.vgm"; path = "43%20Search.vgz"; hash = "sha256-D3LRZuCsdo35zC5vyVn6jiMla8MkV8Hj1F8pTUj6mao="; }
    { name = "44 Girl in the Lake's Surface.vgm"; path = "44%20Girl%20in%20the%20Lake%27s%20Surface.vgz"; hash = "sha256-OS1vnGzLq/WvBCjIGrvcZKBV8lA8YuSQBky57mEtT+c="; }
    { name = "45 Note.vgm"; path = "45%20Note.vgz"; hash = "sha256-p7VWXC0PzMdQkJkzjudx1ROURRUYAkNTxRaIT56RPpE="; }
    { name = "46 Movement 2.vgm"; path = "46%20Movement%202.vgz"; hash = "sha256-Sc1JgdxTeMNGjN18zGVIuAI0s6BLwRMxPJlm92JZhbU="; }
    { name = "47 Movement 3.vgm"; path = "47%20Movement%203.vgz"; hash = "sha256-I1kCtrHrohLBz3rYunFBxW0ZhQtTQid45aGVuIIrOzQ="; }
    { name = "48 School.vgm"; path = "48%20School.vgz"; hash = "sha256-+N53epj3GOw+3cRmQkhVCf74DmhzzG+rpdGDzaEgn+Q="; }
    { name = "49 Movement (Night).vgm"; path = "49%20Movement%20%28Night%29.vgz"; hash = "sha256-4oO4HQU+F7aVFcUm6K1uNZoGNMaYS7Y8lqIi73I+VSk="; }
    { name = "50 Those Who Leave.vgm"; path = "50%20Those%20Who%20Leave.vgz"; hash = "sha256-TplB318MGOGPv5qMBxTR8etoiV50L8Bf0UhdTpd4JcI="; }
    { name = "51 Burial Chamber.vgm"; path = "51%20Burial%20Chamber.vgz"; hash = "sha256-uXUIjGyDlpt68PPgQCkzv7m0Tit1F9n+qXQRgSD0Rv0="; }
    { name = "52 Yui Narusawa.vgm"; path = "52%20Yui%20Narusawa.vgz"; hash = "sha256-7+cCKHDnpVJtH0FzyGlPFaF4Wvo5ns/vw1n4oTDiLpI="; }
    { name = "53 Lower Grade Girl.vgm"; path = "53%20Lower%20Grade%20Girl.vgz"; hash = "sha256-RfzpIC0ZYrZxlAjaKGmnd9IbITHpH7KpPgVlSKncBx8="; }
    { name = "54 Quickening.vgm"; path = "54%20Quickening.vgz"; hash = "sha256-k9JVws3fhl6XcWatWc4PdPZeP/vvBGZQFnsCnOZDLD0="; }
    { name = "55 Rare Metal.vgm"; path = "55%20Rare%20Metal.vgz"; hash = "sha256-GBVdZan1TRGntVqAwMvWvUxuuteul0GI9m1T38yy4f8="; }
    { name = "56 CLAIR DE LUNE.vgm"; path = "56%20CLAIR%20DE%20LUNE.vgz"; hash = "sha256-XtxJn4lcVnDxc3Odh5e8bDy1AysUD/SaeIg0IHjAnl4="; }
    { name = "57 Silence.vgm"; path = "57%20Silence.vgz"; hash = "sha256-BUMSIimG3mqvEMu5YERH3a64IeAPyoAgpPESfa4qCPM="; }
    { name = "58 Contact.vgm"; path = "58%20Contact.vgz"; hash = "sha256-MixXujN57bs9D86Ajp+q9ktfHbC6Gou/yYN2J0ickms="; }
    { name = "59 Comical.vgm"; path = "59%20Comical.vgz"; hash = "sha256-EXc2pAVjk5Dev/wKHWGAhbhQFzMQpDi8095Fpu7SluI="; }
    { name = "60 GABU.vgm"; path = "60%20GABU.vgz"; hash = "sha256-EC8CAZmpT9x2gbw+7SqsDmZ7J4K8cYcSXmj1R0bP95M="; }
    { name = "61 Invasion.vgm"; path = "61%20Invasion.vgz"; hash = "sha256-R6Tqu8bFUh9d3huUDBo2VJS36YwCognhM82j8V53uo0="; }
    { name = "62 Scarry Thing Discovery.vgm"; path = "62%20Scarry%20Thing%20Discovery.vgz"; hash = "sha256-Ff1SlnQzU8YRFdXsPGTRHuKj69GUfJX3cID9C3fvcV8="; }
    { name = "63 Got Item.vgm"; path = "63%20Got%20Item.vgz"; hash = "sha256-fFdANecDdbEAKSpTpYlcrv3tWWsJLutYYyz4xNpf944="; }
    { name = "64 Discovery.vgm"; path = "64%20Discovery.vgz"; hash = "sha256-a+mPleOaKeNvS5fFQ6BpFz1aYgDwYAu0P+u6UcKHSwk="; }
    { name = "65 Discovery 2.vgm"; path = "65%20Discovery%202.vgz"; hash = "sha256-lYkXNyPWEKUb3SbBsp9WN+x5Xqg3ihrA64BcvFL/GBA="; }
    { name = "66 Selection.vgm"; path = "66%20Selection.vgz"; hash = "sha256-4tR8GisT9DzoILdh3Esy0A3tyDOa2HaVcE8xAP25hhM="; }
    { name = "67 Orb Discovery.vgm"; path = "67%20Orb%20Discovery.vgz"; hash = "sha256-lGFsdI/RGZK5kKSWEBX2Xv6rEVv9i3z4aQ1itqwUJ+4="; }
    { name = "68 Other World 1.vgm"; path = "68%20Other%20World%201.vgz"; hash = "sha256-WIauLJK7ou9/8cCzW0r3t3Wzyj9Lzx5tfw0EWzkwim0="; }
    { name = "69 Other World 1 (Version B).vgm"; path = "69%20Other%20World%201%20%28Version%20B%29.vgz"; hash = "sha256-pPdZ3kYVg5gHG/feqFfWqM4ogBcWaP46f+qTjWm6kr8="; }
    { name = "70 Other World 2.vgm"; path = "70%20Other%20World%202.vgz"; hash = "sha256-y1QpQ+jDZxN+oUpZlFwnsEKg6Jamm2pTwWuDyoBrBA8="; }
    { name = "71 Celes.vgm"; path = "71%20Celes.vgz"; hash = "sha256-AlRN3/QAMD9iF2e6w+nT/JzjNIggXfVmGnQDon6I2Hw="; }
    { name = "72 Coffin.vgm"; path = "72%20Coffin.vgz"; hash = "sha256-ie+ECXfFwBNyEBkERC41Pur1DG3Jby8SkFQs+ZSBK6M="; }
    { name = "73 Departure.vgm"; path = "73%20Departure.vgz"; hash = "sha256-jR2TTyBxlkNYEU8NYAolLI6FM6NnUIpbGK1JTEYhg3s="; }
    { name = "74 Temple.vgm"; path = "74%20Temple.vgz"; hash = "sha256-hu/zb/ELOhvRmI7AF0taKrNXWBxX6bSxQYGC0UvreOA="; }
    { name = "75 Growth.vgm"; path = "75%20Growth.vgz"; hash = "sha256-+dymd4B0w+k8o3i/7tl2DlFUiW36Z8ccge+xI343XsY="; }
    { name = "76 Parting.vgm"; path = "76%20Parting.vgz"; hash = "sha256-dtdlxVuzjDZ/OIsQZEgRTdd/aBFtAyP1o0oGqrjDUYg="; }
    { name = "77 WANPAKU.vgm"; path = "77%20WANPAKU.vgz"; hash = "sha256-ZTskQov5hTxTsRFMApI2CjMNOaq8PrkIw49vSEHj7SU="; }
    { name = "78 Travel.vgm"; path = "78%20Travel.vgz"; hash = "sha256-E09Ka1MO2NMrYVy2rF6GgSuViiFq42ADKKGyTEG8cDs="; }
    { name = "79 Imperial Capital.vgm"; path = "79%20Imperial%20Capital.vgz"; hash = "sha256-otsh2ZVTidaHUsDVEFV99XCkysEUmAgXK2vbp8qfqok="; }
    { name = "80 Tension.vgm"; path = "80%20Tension.vgz"; hash = "sha256-22xVFMhBoDTBiXyMgO8ZkFD4BBmJPCHIsKg4ggKj8rw="; }
    { name = "81 Ending.vgm"; path = "81%20Ending.vgz"; hash = "sha256-47ToBq7COdVZjuGshKjKiwpGWKsVAebf1mU4I7mG5h8="; }
    { name = "82 Ruins.vgm"; path = "82%20Ruins.vgz"; hash = "sha256-S5d6/u8NYInk4NqIckQ5wSCzAK243m8HAwsVQS4Egj0="; }
    { name = "83 DEBU.vgm"; path = "83%20DEBU.vgz"; hash = "sha256-y1r2Rz/nonaiUgqOBVEdve1HQ44TiFRbqG60P63UnN0="; }
    { name = "84 Reunion.vgm"; path = "84%20Reunion.vgz"; hash = "sha256-XUAZscI4BY2LeQ3UwUS3/jGWv+8u5zEh7sZ+d2mC6sA="; }
    { name = "85 Fountain.vgm"; path = "85%20Fountain.vgz"; hash = "sha256-JLxX05QIZK0mg0LZJMcmM9ahv8hZm2tq9akUyfZi4h0="; }
    { name = "86 Underground Labyrinth.vgm"; path = "86%20Underground%20Labyrinth.vgz"; hash = "sha256-BjW0wfNghg3FsYlms3sXcrRWHP6Hr8JyLBQnIaaNP18="; }
    { name = "87 Underground Labyrinth 2.vgm"; path = "87%20Underground%20Labyrinth%202.vgz"; hash = "sha256-ZVPgtonQSWfTRoAGk0lmcpguNeinRo/TWsx2/yo34qI="; }
    { name = "88 Sudden Fall.vgm"; path = "88%20Sudden%20Fall.vgz"; hash = "sha256-rYWRzKpU/2wYuJ++7Wi05ne0sUXkrpK+JZGdHoQx/4Q="; }
    { name = "89 Prisoner.vgm"; path = "89%20Prisoner.vgz"; hash = "sha256-+5mniFlyfoCk8PAa6E3msP7yk8gz5o3AEh+yrT1GaRc="; }
  ];

  srcOf = f: pkgs.fetchurl { url = "${base}/${f.path}"; hash = f.hash; };

in
pkgs.runCommand "yuno-pc98-vgm" {
  # "<src> <name>" per line; `read`'s last field keeps the spaces in the
  # output name. Derivation contexts in the string are tracked, so the
  # fetches build before this runs.
  manifest = pkgs.writeText "manifest" (pkgs.lib.concatStringsSep "\n" (map (f: "${srcOf f} ${f.name}") files));
  nativeBuildInputs = [ pkgs.gzip ];
} ''
  mkdir -p $out
  n=0
  while read -r src name; do
    gunzip -c "$src" > "$out/$name" || { echo "gunzip failed: $name"; exit 1; }
    n=$((n + 1))
  done < "$manifest"
  [ "$n" -eq 89 ] || { echo "expected 89 tracks, got $n"; exit 1; }
  # every track must be a VGM file (these rips use the "Vgm " magic)
  for f in "$out"/*; do
    head -c 4 "$f" | grep -qi '^vgm ' || { echo "bad VGM header: $f"; exit 1; }
  done
''
