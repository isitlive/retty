<script setup lang="ts">
import { onMounted, onUnmounted } from 'vue'
import { useData, withBase } from 'vitepress'
import DefaultTheme from 'vitepress/theme'

const { frontmatter, lang } = useData()

// VitePress dismisses the navigation on route changes. Also allow the
// keyboard to close it and return to the very same toggle.
function onNavigationKey(event: KeyboardEvent) {
  if (event.defaultPrevented || event.isComposing || !['Escape', 'Tab'].includes(event.key)) return
  const toggle = document.querySelector<HTMLButtonElement>('button[aria-controls="VPNavScreen"][aria-expanded="true"]')
  const screen = document.getElementById('VPNavScreen')
  if (!toggle || !screen || document.querySelector('.VPLocalSearchBox')) return

  if (event.key === 'Escape') {
    event.preventDefault()
    toggle.click()
    toggle.focus()
    return
  }

  const items = Array.from(screen.querySelectorAll<HTMLElement>('a[href], button:not([disabled])'))
    .filter(el => el.tabIndex >= 0 && el.getClientRects().length)
  const last = items[items.length - 1]
  if (last && (event.shiftKey ? document.activeElement === toggle : document.activeElement === last)) {
    event.preventDefault()
    const target = event.shiftKey ? last : toggle
    target.focus()
  }
}

onMounted(() => document.addEventListener('keydown', onNavigationKey))
onUnmounted(() => document.removeEventListener('keydown', onNavigationKey))
</script>

<template>
  <DefaultTheme.Layout>
    <template #home-hero-image v-if="frontmatter.hero?.image?.src">
      <a class="retty-preview" :href="withBase(frontmatter.hero.image.src)"
        :title="lang.startsWith('zh') ? '查看原图' : 'View full size'">
        <img :src="withBase(frontmatter.hero.image.src)" :alt="frontmatter.hero.image.alt"
          width="1110" height="748" fetchpriority="high" />
      </a>
    </template>
  </DefaultTheme.Layout>
</template>
