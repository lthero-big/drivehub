package com.drivehub.app

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import com.drivehub.app.ui.AppViewModel
import com.drivehub.app.ui.components.GroupCard
import com.drivehub.app.ui.screens.*
import com.drivehub.app.ui.theme.DriveHubTheme
import com.drivehub.app.ui.theme.Dh
import com.drivehub.app.ui.theme.ThemeMode
import com.github.takahirom.roborazzi.captureRoboImage
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(AndroidJUnit4::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [34], qualifiers = "w400dp-h860dp-xxhdpi")
class ScreenshotTestSwitch {
    @get:Rule val rule = createComposeRule()

    @Test fun glassLight() = states(SwitchStyle.Glass, false)
    @Test fun glassDark() = states(SwitchStyle.Glass, true)
    @Test fun monoLight() = states(SwitchStyle.Mono, false)
    @Test fun monoDark() = states(SwitchStyle.Mono, true)

    private fun states(style: SwitchStyle, dark: Boolean) {
        val bg = if (style == SwitchStyle.Glass) {
            if (dark) Color(0xff0a0f18) else Color(0xffedf2f8)
        } else if (dark) Color(0xff0f0f0f) else Color(0xfff7f7f7)
        rule.setContent {
            DriveHubTheme(if (dark) ThemeMode.Dark else ThemeMode.Light) {
                Column(Modifier.width(96.dp).background(bg).testTag("states"),
                    horizontalAlignment = Alignment.CenterHorizontally) {
                    repeat(6) { i ->
                        Box(Modifier.testTag("item$i")) {
                            TrialSwitch(style, i == 1 || i == 5, i < 4, i == 3) { fail() }
                        }
                    }
                }
            }
        }
        rule.onNodeWithTag("item5").performTouchInput { swipeLeft() }
        val knob = rule.onNodeWithTag("item2")
        knob.performTouchInput { down(center); moveBy(Offset(15.dp.toPx(), 0f)) }
        rule.mainClock.advanceTimeBy(800)
        rule.onNodeWithTag("states").captureRoboImage("build/screenshots/$style-$dark.png")
        knob.performTouchInput { cancel() }
    }

    private val switch = SemanticsMatcher.expectValue(SemanticsProperties.Role, Role.Switch)

    @Test fun glassGestures() = gestures(SwitchStyle.Glass)
    @Test fun monoGestures() = gestures(SwitchStyle.Mono)

    private fun gestures(style: SwitchStyle) {
        var checked by mutableStateOf(false)
        var enabled by mutableStateOf(true)
        var calls = 0
        lateinit var scroll: androidx.compose.foundation.ScrollState
        rule.setContent {
            DriveHubTheme(ThemeMode.Light) {
                scroll = rememberScrollState()
                Column(Modifier.verticalScroll(scroll)) {
                    Spacer(Modifier.height(200.dp))
                    GroupCard {
                        ThumbnailRow(style, checked, { calls++; checked = it }, enabled)
                    }
                    Spacer(Modifier.height(1000.dp))
                }
            }
        }
        val row = rule.onNode(switch)
        row.assertTextContains("显示图片 / 视频缩略图").assertIsOff()
        row.performTouchInput { click(centerLeft + Offset(70.dp.toPx(), 0f)) }
        row.assertIsOn()
        row.performTouchInput { click(centerRight - Offset(42.dp.toPx(), 0f)) }
        row.assertIsOff()
        row.performTouchInput { swipe(centerRight - Offset(54.dp.toPx(), 0f), centerRight) }
        row.assertIsOn()
        rule.runOnIdle {
            assertEquals(3, calls)
            assertEquals(0, scroll.value)
            checked = false
        }
        row.assertIsOff()
        row.performTouchInput {
            val start = centerRight - Offset(42.dp.toPx(), 0f)
            swipe(start, start - Offset(6.dp.toPx(), 100.dp.toPx()))
        }
        rule.runOnIdle {
            assertTrue(scroll.value > 0)
            assertEquals(3, calls)
            enabled = false
            checked = true
        }
        row.assertIsNotEnabled().assertIsOn()
        row.performTouchInput { click() }
        rule.runOnIdle { assertEquals(3, calls) }
    }

    @Test fun glassPage() = page(ThemeMode.Light, SwitchStyle.Glass)
    @Test fun monoPage() = page(ThemeMode.Dark, SwitchStyle.Mono)
    private fun page(mode: ThemeMode, style: SwitchStyle) {
        val vm = AppViewModel(ApplicationProvider.getApplicationContext())
        vm.prefs.username = "demo"
        vm.prefs.serverUrl = "https://drive.example.com"
        rule.setContent {
            DriveHubTheme(mode) {
                Box(Modifier.fillMaxSize().background(Dh.c.bg)) { MeScreen(vm) {} }
            }
        }
        rule.onNodeWithText("开关风格").performClick()
        rule.onNodeWithText(style.label).performClick()
        rule.onNode(switch).performClick()
        rule.waitForIdle()
        rule.onRoot().captureRoboImage("build/screenshots/me-$style.png")
        val fresh = AppViewModel(ApplicationProvider.getApplicationContext())
        assertEquals(style.key, fresh.prefs.switchStyle)
        assertFalse(fresh.thumbnails.value)
    }

    @OptIn(ExperimentalTestApi::class, androidx.compose.ui.ExperimentalComposeUiApi::class)
    @Test fun keyboardAndCancelledDrag() {
        var checked by mutableStateOf(false)
        var calls = 0
        lateinit var input: androidx.compose.ui.input.InputModeManager
        rule.setContent {
            input = androidx.compose.ui.platform.LocalInputModeManager.current
            DriveHubTheme(ThemeMode.Light) {
                GroupCard {
                    ThumbnailRow(SwitchStyle.Glass, checked, { calls++; checked = it })
                }
            }
        }
        val row = rule.onNode(switch)
        rule.runOnIdle { input.requestInputMode(androidx.compose.ui.input.InputMode.Keyboard) }
        row.performSemanticsAction(androidx.compose.ui.semantics.SemanticsActions.RequestFocus)
        row.assertIsFocused()
        row.performKeyInput { pressKey(Key.Enter) }
        row.assertIsOn()
        row.performKeyInput { pressKey(Key.Spacebar) }
        row.assertIsOff()
        row.performTouchInput {
            down(centerRight - Offset(54.dp.toPx(), 0f))
            moveBy(Offset(48.dp.toPx(), 0f))
        }
        rule.mainClock.advanceTimeBy(600)
        row.performTouchInput { cancel() }
        rule.mainClock.advanceTimeBy(600)
        row.assertIsOff()
        rule.runOnIdle { assertEquals(2, calls) }
    }
}
