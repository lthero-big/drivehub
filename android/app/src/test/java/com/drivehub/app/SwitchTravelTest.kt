package com.drivehub.app

import com.drivehub.app.ui.screens.resistedPosition
import org.junit.Assert.assertEquals
import org.junit.Test

class SwitchTravelTest {
    @Test fun onlyExcessTravelIsDamped() {
        assertEquals(.5f, resistedPosition(.5f), 0f)
        assertEquals(-1f / 18, resistedPosition(-1f), .00001f)
        assertEquals(1f + 1f / 18, resistedPosition(2f), .00001f)
    }
}
