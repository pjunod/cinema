package tv.plurx.app.data

import android.app.Application
import androidx.datastore.preferences.core.preferencesOf
import androidx.datastore.preferences.core.stringPreferencesKey
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class SavedClusterTest {
    private val first = "http://10.42.1.10:32400"
    private val second = "http://10.42.1.11:32400"
    private val store = SettingsStore(RuntimeEnvironment.getApplication())
    private suspend fun saved() = store.flow.first()

    @Test fun aServerSavedByAnEarlierBuildHasNoClusterDetails() {
        val old = preferencesOf(stringPreferencesKey("origin") to first, stringPreferencesKey("instance_id") to "cluster-a")
        assertEquals(SavedCluster(), SavedCluster.read(old))
    }

    @Test fun aStoredPinIsReadInCanonicalForm() {
        val saved = preferencesOf(stringPreferencesKey("pinned_node") to """{"url":"HTTP://LAB1.test:80/","label":"lab1"}""")
        assertEquals(ClusterNode("http://lab1.test", "lab1"), SavedCluster.read(saved).pinnedNode)
        val unusable = preferencesOf(stringPreferencesKey("pinned_node") to """{"url":"ftp://lab1.test","label":"lab1"}""")
        assertNull(SavedCluster.read(unusable).pinnedNode)
    }

    @Test fun nodesPinAndIdentitySurviveAChangeOfNode() = runBlocking {
        store.clearServer()
        val nodes = listOf(ClusterNode(first, "lab1"), ClusterNode(second, "lab2"))
        store.saveOrigin(first, "cluster-a", presentNodes = true, pinned = nodes[0])
        store.saveClusterNodes(nodes)
        store.saveSession(first, "token", "viewer", 7)
        store.recordWorkingOrigin(second)
        assertEquals(second, saved().origin)
        assertEquals(first, saved().identityOrigin)
        assertEquals("token", saved().token)
        assertEquals(nodes, saved().cluster.nodes)
        assertEquals(nodes[0], saved().cluster.pinInForce)

        assertNull(store.savePresentNodes(false))
        assertEquals("a pin stays stored while nodes are hidden", nodes[0], saved().cluster.pinnedNode)
        assertEquals(nodes[0], store.savePresentNodes(true))
        store.relabelPin("lab1 upstairs")
        assertEquals("lab1 upstairs", saved().cluster.pinnedNode?.label)

        // Choosing the server itself unpins it and keeps the rest.
        store.saveOrigin(second, "CLUSTER-A", presentNodes = true)
        assertNull(saved().cluster.pinnedNode)
        assertEquals(nodes, saved().cluster.nodes)
        assertEquals(first, saved().identityOrigin)

        store.saveOrigin(second, "cluster-b")
        assertEquals(SavedCluster(identityOrigin = second), saved().cluster)
        store.clearServer()
        assertEquals(SavedCluster(), saved().cluster)
    }
}
