const frame = document.querySelector('figure img')
const button = document.querySelector('figure button')
const preference = matchMedia('(prefers-reduced-motion: reduce)')
const still = frame.src
const alt = frame.alt

function play(enabled) {
  frame.src = enabled ? '/workspace.apng' : still
  frame.alt = enabled
    ? document.documentElement.lang === 'en'
      ? 'Velune switches between one and two conversations on Mac. Open full size.'
      : 'Velune 在 Mac 上切换单会话与分屏，打开完整动图'
    : alt
  button.textContent = enabled ? button.dataset.pause : button.dataset.play
  button.onclick = () => play(!enabled)
}
button.hidden = false
preference.onchange = () => play(!preference.matches)
play(!preference.matches)
