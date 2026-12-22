package oyna.abugeek.mobile

import android.content.Context
import androidx.activity.ComponentDialog
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.unit.dp

@Composable
internal fun Form(content: @Composable ColumnScope.() -> Unit) {
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
        Column(
            Modifier.widthIn(max = 640.dp).fillMaxWidth().verticalScroll(rememberScrollState()).padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
            content = content,
        )
    }
}

@Composable
internal fun Heading(label: String) {
    Text(label, Modifier.semantics { heading() }, style = MaterialTheme.typography.titleLarge)
}

@Composable
internal fun Section(label: Int) {
    Text(stringResource(label), Modifier.padding(top = 12.dp).semantics { heading() },
        style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary)
}

@Composable
internal fun Action(label: Int, primary: Boolean = false, enabled: Boolean = true, click: () -> Unit) {
    val modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp)
    if (primary) Button(click, modifier, enabled) { Text(stringResource(label)) }
    else OutlinedButton(click, modifier, enabled) { Text(stringResource(label)) }
}

@Composable
internal fun Option(label: String, checked: Boolean, detail: String? = null, enabled: Boolean = true, change: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth().toggleable(checked, enabled, Role.Switch, change).padding(vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Column(Modifier.weight(1f)) {
            Text(label)
            if (detail != null) Text(detail, style = MaterialTheme.typography.bodySmall)
        }
        Switch(checked, null, enabled = enabled)
    }
}

/** Rows that belong together, on one card with a thin line between them. */
@Composable
internal fun RowGroup(content: @Composable ColumnScope.() -> Unit) {
    Card(Modifier.fillMaxWidth()) {
        Column(Modifier.background(MaterialTheme.colorScheme.outlineVariant),
            verticalArrangement = Arrangement.spacedBy(1.dp), content = content)
    }
}

/** One row of a [RowGroup]: what it is, what it is set to, and where it leads. */
@Composable
internal fun RowItem(
    title: String,
    detail: String? = null,
    value: String? = null,
    icon: Int? = null,
    danger: Boolean = false,
    trailing: (@Composable () -> Unit)? = null,
    click: (() -> Unit)? = null,
) {
    val target = if (click == null) Modifier else Modifier.clickable(role = Role.Button, onClick = click)
    val quiet = MaterialTheme.colorScheme.onSurfaceVariant
    Row(
        Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceContainerHighest).then(target)
            .heightIn(min = 56.dp).padding(horizontal = 16.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        icon?.let { Icon(painterResource(it), null, tint = MaterialTheme.colorScheme.primary) }
        Column(Modifier.weight(1f)) {
            Text(title, color = if (danger) MaterialTheme.colorScheme.error else Color.Unspecified)
            detail?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = quiet) }
        }
        value?.let {
            Text(it, Modifier.weight(1f, fill = false), color = quiet, textAlign = androidx.compose.ui.text.style.TextAlign.End)
        }
        if (trailing != null) trailing()
        else if (click != null && !danger) Icon(painterResource(R.drawable.ic_chevron_right), null, tint = quiet)
    }
}

/** A switch as one row of a [RowGroup]. */
@Composable
internal fun RowSwitch(label: String, checked: Boolean, detail: String? = null, change: (Boolean) -> Unit) {
    Box(Modifier.background(MaterialTheme.colorScheme.surfaceContainerHighest).padding(horizontal = 16.dp, vertical = 4.dp)) {
        Option(label, checked, detail, change = change)
    }
}

/** A Compose prompt for actions initiated by activity and stream callbacks. */
internal class OynaDialog(private val owner: Context) {
    private val window = ComponentDialog(owner)
    private var title = ""
    private var message = ""
    private var body: @Composable () -> Unit = {}
    private var positive: Pair<Int, ((OynaDialog, Int) -> Unit)?>? = null
    private var negative: Pair<Int, ((OynaDialog, Int) -> Unit)?>? = null
    private var neutral: Pair<Int, ((OynaDialog, Int) -> Unit)?>? = null
    private var submit: (() -> Unit)? = null

    fun setTitle(value: String) = apply { title = value }
    fun setTitle(id: Int) = setTitle(owner.getString(id))
    fun setMessage(value: String) = apply { message = value }
    fun setMessage(id: Int) = setMessage(owner.getString(id))
    fun content(block: @Composable () -> Unit) = apply { body = block }
    fun setPositiveButton(id: Int, action: ((OynaDialog, Int) -> Unit)?) = apply { positive = id to action }
    fun setNegativeButton(id: Int, action: ((OynaDialog, Int) -> Unit)?) = apply { negative = id to action }
    fun setNeutralButton(id: Int, action: ((OynaDialog, Int) -> Unit)?) = apply { neutral = id to action }
    fun validate(id: Int, action: () -> Unit) = apply { positive = id to null; submit = action }
    fun setOnDismissListener(action: () -> Unit) = apply { window.setOnDismissListener { action() } }
    fun setItems(labels: Array<out CharSequence>, action: ((OynaDialog, Int) -> Unit)?) =
        setSingleChoiceItems(labels, -1, action)
    fun setSingleChoiceItems(labels: Array<out CharSequence>, checked: Int, action: ((OynaDialog, Int) -> Unit)?) = content {
        labels.forEachIndexed { index, label ->
            Row(Modifier.fillMaxWidth().clickable {
                dismiss()
                action?.invoke(this@OynaDialog, index)
            }.heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically) {
                if (checked >= 0) RadioButton(index == checked, null, Modifier.padding(end = 10.dp))
                Text(label.toString())
            }
        }
    }

    fun setCancelable(value: Boolean) = apply { window.setCancelable(value) }
    fun dismiss() = window.dismiss()
    fun show() {
        window.requestWindowFeature(android.view.Window.FEATURE_NO_TITLE)
        window.window?.setBackgroundDrawableResource(android.R.color.transparent)
        window.setContentView(ComposeView(owner).apply {
            setContent {
                OynaComposeTheme {
                    Surface(shape = MaterialTheme.shapes.extraLarge) {
                        Column(Modifier.widthIn(max = 480.dp).fillMaxWidth().verticalScroll(rememberScrollState()).padding(24.dp),
                            verticalArrangement = Arrangement.spacedBy(12.dp)) {
                            if (this@OynaDialog.title.isNotBlank()) Heading(this@OynaDialog.title)
                            if (message.isNotBlank()) Text(message)
                            body()
                            listOfNotNull(positive, neutral, negative).forEach { button ->
                                Action(button.first, button === positive) {
                                    val check = submit
                                    if (button === positive && check != null) check()
                                    else {
                                        dismiss()
                                        button.second?.invoke(this@OynaDialog, button.first)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        })
        window.show()
    }
}

internal class FormField(initial: String = "") {
    var value by mutableStateOf(initial)
    var error by mutableStateOf<String?>(null)

    @Composable
    fun Input(label: String, secret: Boolean = false, numeric: Boolean = false) {
        OutlinedTextField(value, { value = it; error = null }, Modifier.fillMaxWidth(),
            label = { Text(label) }, isError = error != null, singleLine = true,
            keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(
                keyboardType = when {
                    secret -> androidx.compose.ui.text.input.KeyboardType.Password
                    numeric -> androidx.compose.ui.text.input.KeyboardType.Number
                    else -> androidx.compose.ui.text.input.KeyboardType.Text
                }),
            visualTransformation = if (secret) androidx.compose.ui.text.input.PasswordVisualTransformation()
                else androidx.compose.ui.text.input.VisualTransformation.None)
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
    }
}
