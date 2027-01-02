import "./arrival.css";

export function mountArrival() {
  if (!document.getElementById("stage-drop-arrival-fx")) {
    document.body.insertAdjacentHTML("beforeend", `
  <div id="stage-drop-arrival-fx" class="stage-drop-arrival-fx hidden" aria-live="polite">
    <div class="stage-cyclone-wrap" aria-hidden="true">
      <svg class="stage-cyclone-svg" viewBox="0 0 260 320" fill="none" xmlns="http://www.w3.org/2000/svg">
        <!-- 足元の転送ベースリング（3重） -->
        <ellipse class="cyclone-base b1" cx="130" cy="288" rx="92" ry="18" />
        <ellipse class="cyclone-base b2" cx="130" cy="288" rx="68" ry="13" />
        <ellipse class="cyclone-base b3" cx="130" cy="288" rx="44" ry="8" />
        <!-- 脚から頭へ徐々に積み上がる高密度11層リング（エメラルドグリーン統一） -->
        <ellipse class="cyclone-ring r1" cx="130" cy="272" rx="64" ry="12" />
        <ellipse class="cyclone-ring r2" cx="130" cy="250" rx="70" ry="14" />
        <ellipse class="cyclone-ring r3" cx="130" cy="228" rx="76" ry="15" />
        <ellipse class="cyclone-ring r4" cx="130" cy="206" rx="81" ry="16" />
        <ellipse class="cyclone-ring r5" cx="130" cy="184" rx="86" ry="17" />
        <ellipse class="cyclone-ring r6" cx="130" cy="162" rx="90" ry="18" />
        <ellipse class="cyclone-ring r7" cx="130" cy="140" rx="94" ry="19" />
        <ellipse class="cyclone-ring r8" cx="130" cy="118" rx="98" ry="20" />
        <ellipse class="cyclone-ring r9" cx="130" cy="96" rx="102" ry="21" />
        <ellipse class="cyclone-ring r10" cx="130" cy="74" rx="106" ry="22" />
        <ellipse class="cyclone-ring r11" cx="130" cy="52" rx="110" ry="23" />
        <!-- 螺旋に駆け上がるデータストリーム（3本） -->
        <path class="cyclone-swirl s1" d="M 72 284 C 48 250, 212 232, 198 194 C 184 156, 44 148, 52 108 C 60 72, 184 62, 218 42" />
        <path class="cyclone-swirl s2" d="M 188 284 C 212 248, 48 228, 62 190 C 76 152, 216 144, 208 104 C 200 68, 76 58, 42 40" />
        <path class="cyclone-swirl s3" d="M 106 286 C 176 260, 82 218, 174 176 C 216 156, 56 120, 146 78 C 182 62, 114 44, 152 30" />
        <!-- 下から上へ昇る光の粒子 -->
        <circle class="cyclone-spark sp1" cx="76" cy="256" r="2.2" />
        <circle class="cyclone-spark sp2" cx="186" cy="238" r="2.6" />
        <circle class="cyclone-spark sp3" cx="62" cy="204" r="2.0" />
        <circle class="cyclone-spark sp4" cx="198" cy="182" r="2.4" />
        <circle class="cyclone-spark sp5" cx="84" cy="150" r="2.2" />
        <circle class="cyclone-spark sp6" cx="176" cy="126" r="2.5" />
        <circle class="cyclone-spark sp7" cx="68" cy="96" r="2.0" />
        <circle class="cyclone-spark sp8" cx="194" cy="72" r="2.2" />
      </svg>
    </div>
    <div id="stage-drop-arrival-text" class="stage-drop-arrival-text"></div>
  </div>`);
  }
  return document.getElementById("stage-drop-arrival-fx")!;
}
