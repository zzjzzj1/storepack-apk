package io.github.zzjzzj1.storepack.demo;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ClipData;
import android.content.Intent;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.provider.DocumentsContract;
import android.text.InputType;
import android.text.TextUtils;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.widget.EditText;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.TextView;

import io.github.zzjzzj1.storepack.StorePack;

import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.function.IntConsumer;

public final class MainActivity extends Activity {
    private static final int OPEN = 12, EXPORT = 13;
    private static final int INK = 0xff142f31, MUTED = 0xff536d70, BRAND = 0xff006f63,
            BLUE = 0xff355dbb, MINT = 0xff98f5d4, SKY = 0xffacd3ff,
            LINE = 0xffe5ecec, PAGE = 0xfff3f7f7, WHITE = Color.WHITE;
    private static final int FULL = ViewGroup.LayoutParams.MATCH_PARENT;
    private static final int WRAP = ViewGroup.LayoutParams.WRAP_CONTENT;

    private DemoState state;
    private TextView badge, summary, spValue, zValue, spSpeed, zSpeed, run, save, hint,
            maxBytes, threads, budget, notice;
    private LinearLayout files, controls, dashboard, storePackControls;
    private ProgressBar progress;
    private FileRow first, second;
    private Choice modes, rounds;
    private final List<View> locks = new ArrayList<>();
    private final List<View> storePackOnly = new ArrayList<>();

    @Override public void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        state = (DemoState)getLastNonConfigurationInstance();
        if (state == null) state = new DemoState(getApplicationContext());
        buildUi();
        state.render = this::render;
        render();
    }

    @Override public Object onRetainNonConfigurationInstance() { return state; }

    @Override protected void onDestroy() {
        state.render = null;
        if (!isChangingConfigurations()) state.dispose();
        super.onDestroy();
    }

    private int dp(float v) { return Math.round(v * getResources().getDisplayMetrics().density); }
    private static String fmt(String s, Object... args) { return String.format(Locale.US, s, args); }
    private static String size(long bytes) {
        if (bytes < Benchmark.MIB) return fmt("%.1f KiB", bytes / 1024.0);
        if (bytes >= 1024 * Benchmark.MIB) return fmt("%.2f GiB", bytes / (1024.0 * Benchmark.MIB));
        return fmt("%.2f MiB", bytes / (double)Benchmark.MIB);
    }

    private GradientDrawable shape(int color, float radius) {
        GradientDrawable d = new GradientDrawable();
        d.setColor(color);
        d.setCornerRadius(dp(radius));
        return d;
    }

    private void button(View v, int color, int r, View.OnClickListener click) {
        v.setBackground(new RippleDrawable(ColorStateList.valueOf(0x25006f63),
                shape(color, r), shape(WHITE, r)));
        v.setFocusable(true);
        v.setOnClickListener(click);
    }

    private LinearLayout box(boolean row) {
        LinearLayout v = new LinearLayout(this);
        v.setOrientation(row ? LinearLayout.HORIZONTAL : LinearLayout.VERTICAL);
        if (row) v.setGravity(Gravity.CENTER_VERTICAL);
        return v;
    }

    private <T extends View> T add(LinearLayout parent, T view, int w, int h, float weight) {
        parent.addView(view, new LinearLayout.LayoutParams(w > 0 ? dp(w) : w, h > 0 ? dp(h) : h, weight));
        return view;
    }

    private void gap(LinearLayout parent, int height) { add(parent, new View(this), FULL, height, 0); }
    private void line(LinearLayout parent) {
        View v = new View(this);
        v.setBackgroundColor(LINE);
        parent.addView(v, new LinearLayout.LayoutParams(FULL, dp(1)));
    }

    private TextView label(String s, float sp, int color, boolean strong) {
        TextView v = new TextView(this);
        v.setText(s);
        v.setTextColor(color);
        v.setTextSize(sp);
        v.setGravity(Gravity.CENTER_VERTICAL);
        v.setIncludeFontPadding(false);
        v.setTypeface(Typeface.create(strong ? "sans-serif-medium" : "sans-serif", Typeface.NORMAL));
        return v;
    }

    private TextView center(String s, float sp, int color) {
        TextView t = label(s, sp, color, true);
        t.setGravity(Gravity.CENTER);
        return t;
    }

    private ImageView image(int resource) {
        ImageView icon = new ImageView(this);
        icon.setImageResource(resource);
        return icon;
    }

    private class ButtonLink extends TextView {
        ButtonLink(String title, OnClickListener click) {
            super(MainActivity.this);
            setText(title);
            setTextSize(13);
            setTextColor(BRAND);
            setGravity(Gravity.CENTER);
            setPadding(dp(8), 0, dp(3), 0);
            setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
            button(this, Color.TRANSPARENT, 9, click);
            locks.add(this);
        }
    }

    private void buildUi() {
        LinearLayout root = box(false);
        root.setBackgroundColor(PAGE);
        if (Build.VERSION.SDK_INT >= 30) {
            getWindow().setDecorFitsSystemWindows(false);
            root.setOnApplyWindowInsetsListener((v, insets) -> {
                android.graphics.Insets i = insets.getInsets(
                        WindowInsets.Type.systemBars() | WindowInsets.Type.displayCutout());
                v.setPadding(i.left, i.top, i.right, i.bottom);
                return insets;
            });
        }
        ScrollView scroll = add(root, new ScrollView(this), FULL, 0, 1);
        LinearLayout page = box(false);
        page.setPadding(dp(18), dp(5), dp(18), dp(10));
        scroll.addView(page);
        LinearLayout header = add(page, box(true), FULL, 56, 0);
        add(header, image(R.drawable.ic_launcher), 32, 32, 0);
        TextView title = add(header, label("StorePack", 21, INK, true), WRAP, FULL, 0);
        title.setPadding(dp(9), 0, dp(7), 0);
        TextView demo = add(header, center("DEMO", 10, BRAND), 45, 21, 0);
        demo.setBackground(shape(0xffd7f2e8, 6));
        TextView version = add(header, label("Release  " + BuildConfig.VERSION_NAME, 12, MUTED, false), 0, FULL, 1);
        version.setGravity(Gravity.END | Gravity.CENTER_VERTICAL);
        gap(page, 6);
        buildDashboard(page);
        progress = add(page, new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal), FULL, 5, 0);
        progress.setIndeterminate(true);
        progress.setIndeterminateTintList(ColorStateList.valueOf(BRAND));
        notice = add(page, label("", 13, 0xff9f381a, false), FULL, WRAP, 0);
        notice.setPadding(dp(8), dp(8), dp(8), dp(4));
        LinearLayout sourceHead = add(page, box(true), FULL, 44, 0);
        add(sourceHead, label("测试文件", 16, INK, true), 0, FULL, 1);
        add(sourceHead, new ButtonLink("多选导入", v -> pick()), WRAP, FULL, 0);
        files = add(page, box(false), FULL, WRAP, 0);
        files.setBackground(shape(WHITE, 18));
        first = new FileRow(true);
        line(files);
        second = new FileRow(false);
        LinearLayout configHead = add(page, box(true), FULL, 46, 0);
        add(configHead, label("测试参数", 16, INK, true), 0, FULL, 1);
        maxBytes = add(configHead, new ButtonLink("", v ->
                edit("单个 APK 还原上限（MiB）", state.options.limitMiB, 1, Integer.MAX_VALUE, false,
                        n -> state.options.limitMiB = n)), WRAP, FULL, 0);
        controls = add(page, box(false), FULL, WRAP, 0);
        controls.setBackground(shape(WHITE, 18));
        controls.setPadding(dp(14), dp(2), dp(14), dp(2));
        int start = locks.size();
        storePackControls = add(controls, box(false), FULL, WRAP, 0);
        modes = new Choice(storePackControls, "还原方式", new String[]{"文件", "流式"}, i -> state.options.stream = i == 1);
        line(storePackControls);
        LinearLayout nums = add(storePackControls, box(true), FULL, 82, 0);
        threads = number(nums, "解码线程", false);
        View divider = add(nums, new View(this), 1, 50, 0);
        divider.setBackgroundColor(LINE);
        budget = number(nums, "缓冲预算 (MiB)", true);
        line(controls);
        storePackOnly.addAll(locks.subList(start, locks.size()));
        rounds = new Choice(controls, "测试轮次", new String[]{"1", "2", "4", "6"}, i -> state.options.rounds = new int[]{1,2,4,6}[i]);
        hint = add(page, label("", 12, MUTED, false), FULL, WRAP, 0);
        hint.setPadding(dp(3), dp(10), dp(3), 0);
        hint.setLineSpacing(dp(2), 1);
        LinearLayout footer = add(root, box(true), FULL, 76, 0);
        footer.setPadding(dp(18), dp(8), dp(18), dp(14));
        save = add(footer, center("导出 APK", 15, BRAND), 108, FULL, 0);
        LinearLayout.LayoutParams saveParams = (LinearLayout.LayoutParams)save.getLayoutParams();
        saveParams.setMarginEnd(dp(10));
        button(save, 0xffd8eee9, 15, v -> export());
        run = add(footer, center("", 16, WHITE), 0, FULL, 1);
        button(run, BRAND, 15, v -> {
            if (state.running) state.cancel();
            else if (state.sp == null && state.zstd == null) pick();
            else state.start();
        });
        setContentView(root);
        if (Build.VERSION.SDK_INT >= 30) {
            int flags = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                    | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
            WindowInsetsController controller = getWindow().getInsetsController();
            if (controller != null) controller.setSystemBarsAppearance(flags, flags);
        }
    }

    private void buildDashboard(LinearLayout page) {
        dashboard = add(page, box(false), FULL, WRAP, 0);
        GradientDrawable bg = new GradientDrawable(GradientDrawable.Orientation.TL_BR,
                new int[]{0xff102e38, 0xff11464a});
        bg.setCornerRadius(dp(21));
        dashboard.setBackground(bg);
        dashboard.setPadding(dp(18), dp(14), dp(18), dp(14));
        LinearLayout top = add(dashboard, box(true), FULL, 25, 0);
        add(top, label("还原耗时", 15, WHITE, true), 0, FULL, 1);
        badge = add(top, center("", 12, MINT), WRAP, 24, 0);
        badge.setPadding(dp(10), 0, dp(10), 0);
        badge.setBackground(shape(0x18ffffff, 12));
        gap(dashboard, 12);
        LinearLayout metrics = add(dashboard, box(true), FULL, WRAP, 0);
        for (int i = 0; i < 2; i++) {
            boolean sp = i == 0;
            if (!sp) {
                View bar = add(metrics, new View(this), 1, 66, 0);
                bar.setBackgroundColor(0x32ffffff);
            }
            LinearLayout column = add(metrics, box(false), 0, WRAP, 1);
            if (!sp) column.setPadding(dp(18), 0, 0, 0);
            int color = sp ? MINT : SKY;
            LinearLayout caption = add(column, box(true), FULL, 18, 0);
            add(caption, new View(this), 7, 7, 0).setBackground(shape(color, 4));
            add(caption, label(sp ? "  StorePack" : "  Zstd JNI", 13, color, true), WRAP, FULL, 0);
            LinearLayout metric = add(column, box(true), FULL, 44, 0);
            metric.setBaselineAligned(false);
            TextView value = add(metric, label("—", 34, WHITE, true), WRAP, FULL, 0);
            value.setTypeface(Typeface.create("sans-serif-condensed", Typeface.BOLD));
            value.setLetterSpacing(-0.015f);
            value.setMaxLines(1);
            TextView unit = add(metric, label(" ms", 13, 0xffb7d8d5, false), WRAP, FULL, 0);
            unit.setPadding(dp(2), dp(11),0,0);
            TextView speed = add(column, label("", 12, 0xffb7cfce, false), FULL, 18, 0);
            if (sp) { spValue = value; spSpeed = speed; }
            else { zValue = value; zSpeed = speed; }
        }
        gap(dashboard, 11);
        add(dashboard, new View(this), FULL, 1, 0).setBackgroundColor(0x28ffffff);
        summary = add(dashboard, label("", 12, 0xffdbedeb, false), FULL, WRAP, 0);
        summary.setPadding(0, dp(10), 0, 0);
        dashboard.setOnClickListener(v -> details());
    }

    private final class FileRow {
        final TextView name, desc;
        final ImageView action;
        final LinearLayout row;
        final boolean isStorePack;
        FileRow(boolean sp) {
            isStorePack = sp;
            row = add(files, box(true), FULL, 60, 0);
            row.setPadding(dp(13), 0, 0, 0);
            button(row, Color.TRANSPARENT, 16, v -> pick());
            locks.add(row);
            ImageView icon = add(row, image(R.drawable.ic_document), 36, 36, 0);
            icon.setBackground(shape(sp ? 0xffe2f6ee : 0xffe9f0fc, 10));
            icon.setColorFilter(sp ? BRAND : BLUE);
            icon.setPadding(dp(7),dp(7),dp(7),dp(7));
            LinearLayout copy = add(row, box(false), 0, WRAP, 1);
            copy.setPadding(dp(12),0,0,0);
            name = add(copy, label("", 14, INK, true), FULL, 21, 0);
            name.setSingleLine(true);
            name.setEllipsize(TextUtils.TruncateAt.MIDDLE);
            desc = add(copy, label("", 12, MUTED, false), FULL, 18, 0);
            action = add(row, image(R.drawable.ic_next), 48, 48, 0);
            action.setPadding(dp(14),dp(14),dp(14),dp(14));
            locks.add(action);
        }
        void set(Benchmark.Source item) {
            boolean selected = item != null;
            String type = isStorePack ? "StorePack" : "Zstd JNI";
            name.setText(selected ? item.name : isStorePack ? "选择 .apkr 文件" : "选择 .zst 文件");
            desc.setText(selected ? type + "  ·  " + size(item.bytes) : type);
            action.setImageResource(selected ? R.drawable.ic_clear : R.drawable.ic_next);
            action.setContentDescription((selected ? "移除 " : "选择 ") + type);
            row.setContentDescription(type + "，" + name.getText() + "，点按选择文件");
            button(action, Color.TRANSPARENT, 24, v -> {
                if (selected) state.remove(isStorePack); else pick();
            });
        }
    }

    private final class Choice {
        final TextView[] buttons;
        Choice(LinearLayout parent, String title, String[] labels, IntConsumer select) {
            buttons = new TextView[labels.length];
            LinearLayout row = add(parent, box(true), FULL, 56, 0);
            add(row, label(title, 14, INK, true), 0, FULL, 0.9f);
            LinearLayout group = add(row, box(true), 0, 40, 2);
            group.setBackground(shape(0xffedf2f2, 12));
            group.setPadding(dp(3),dp(3),dp(3),dp(3));
            for (int i = 0; i < labels.length; i++) {
                final int index = i;
                TextView t = add(group, center(labels[i], 14, MUTED), 0, FULL, 1);
                t.setContentDescription(title + " " + labels[i]);
                button(t, Color.TRANSPARENT, 10, v -> {
                    if (!v.isSelected()) {
                        select.accept(index);
                        changed();
                    }
                });
                locks.add(t);
                buttons[i] = t;
            }
        }

        void select(int index) {
            for (int i = 0; i < buttons.length; ++i) {
                boolean active = index == i;
                TextView t = buttons[i];
                t.setSelected(active);
                t.setTextColor(active ? BRAND : MUTED);
                t.setBackground(shape(active ? WHITE : Color.TRANSPARENT, 9));
                t.setElevation(active ? dp(1) : 0);
            }
        }
    }

    private TextView number(LinearLayout parent, String title, boolean mem) {
        LinearLayout field = add(parent, box(false), 0, WRAP, 1);
        field.setPadding(mem ? dp(12) : 0,0,mem ? 0 : dp(12),0);
        TextView caption = add(field, center(title, 12, MUTED), FULL, 22, 0);
        caption.setGravity(Gravity.CENTER);
        LinearLayout row = add(field, box(true), FULL, 42, 0);
        TextView minus = add(row, center("−", 22, BRAND), 38, 36, 0);
        TextView value = add(row, center("", 17, INK), 0, FULL, 1);
        TextView plus = add(row, center("+", 21, BRAND), 38, 36, 0);
        value.setSingleLine(true);
        value.setContentDescription("设置" + title);
        minus.setContentDescription("减少" + title);
        plus.setContentDescription("增加" + title);
        button(minus, 0xffedf5f3, 10, v -> step(mem,-1));
        button(plus, 0xffedf5f3, 10, v -> step(mem,1));
        button(value, Color.TRANSPARENT, 8, v -> edit(title,
                mem ? state.options.budget : state.options.threads,
                mem ? StorePack.MIN_BUFFER_BUDGET_MIB : 1, mem ? 4096 : 16, mem, n -> {
                    if (mem) state.options.budget = n; else state.options.threads = n;
                }));
        locks.add(minus);
        locks.add(plus);
        locks.add(value);
        return value;
    }

    private void step(boolean mem, int sign) {
        if (mem) {
            int old = state.options.budget;
            state.options.budget = old == 0 ? (sign < 0 ? 40 : 100)
                    : Math.max(StorePack.MIN_BUFFER_BUDGET_MIB, Math.min(4096, old + 8 * sign));
        } else {
            state.options.threads = Math.max(1, Math.min(16, state.options.threads + sign));
        }
        changed();
    }

    private void edit(String title, int initial, int low, int high, boolean allowAuto, IntConsumer change) {
        EditText input = new EditText(this);
        input.setInputType(InputType.TYPE_CLASS_NUMBER);
        if (initial > 0) input.setText(String.valueOf(initial));
        else input.setHint("自动");
        input.selectAll();
        LinearLayout content = box(false);
        content.setPadding(dp(24),dp(10),dp(24),0);
        content.addView(input);
        AlertDialog.Builder editor = new AlertDialog.Builder(this).setTitle(title).setView(content)
                .setNegativeButton("取消", null).setPositiveButton("确定", null);
        if (allowAuto) {
            editor.setNeutralButton("自动", (d, which) -> {
                if (initial != 0) {
                    change.accept(0);
                    changed();
                }
            });
        }
        AlertDialog dialog = editor.show();
        dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
            int number;
            try { number = Integer.parseInt(input.getText().toString()); }
            catch (NumberFormatException ignored) { number = 0; }
            if (number < low || number > high) {
                input.setError("允许范围 " + low + " ～ " + high);
                return;
            }
            if (number != initial) {
                change.accept(number);
                changed();
            }
            dialog.dismiss();
        });
    }

    private void changed() {
        state.invalidateResult();
        render();
    }

    private void metric(long[] samples, TextView value, TextView speed) {
        String text = "—", rate = "— MiB/s";
        if (samples != null) {
            double t = Benchmark.Result.ms(samples);
            text = fmt(t < 0.1 ? "%.3f" : t < 10000 ? "%.1f" : "%.0f", t);
            rate = fmt("%.1f MiB/s", state.result.bytes / (double)Benchmark.MIB * 1000 / t);
        }
        value.setTextSize(TypedValue.COMPLEX_UNIT_SP, Math.min(34, 165f / text.length()));
        value.setText(text);
        speed.setText(rate);
    }

    private void render() {
        Benchmark.Result r = state.result;
        Benchmark.Options opt = state.options;
        boolean pair = state.pair();
        boolean empty = state.sp == null && state.zstd == null;
        first.set(state.sp);
        second.set(state.zstd);
        modes.select(opt.stream ? 1 : 0);
        rounds.select(opt.rounds == 1 ? 0 : opt.rounds / 2);
        threads.setText(String.valueOf(opt.threads));
        budget.setText(opt.budget == 0 ? "自动" : String.valueOf(opt.budget));
        maxBytes.setText("输出上限 " + size(opt.limitMiB * Benchmark.MIB) + "  ›");
        metric(r == null ? null : r.sp, spValue, spSpeed);
        metric(r == null ? null : r.zstd, zValue, zSpeed);
        for (View v : locks) v.setEnabled(!state.busy);
        boolean onlyZstd = state.sp == null && state.zstd != null;
        if (onlyZstd) for (View v : storePackOnly) v.setEnabled(false);
        storePackControls.setAlpha(onlyZstd ? .45f : 1f);
        files.setAlpha(state.busy ? .65f : 1f);
        controls.setAlpha(state.busy ? .65f : 1f);
        notice.setVisibility(state.notice.isEmpty() ? View.GONE : View.VISIBLE);
        notice.setText(state.notice);
        notice.setTextColor(state.notice.equals("APK 已保存") ? BRAND : 0xffa53522);
        progress.setVisibility(state.busy ? View.VISIBLE : View.INVISIBLE);
        save.setVisibility(r != null && !state.busy ? View.VISIBLE : View.GONE);
        run.setEnabled(!state.busy || state.running && !state.cancelled());
        run.setAlpha(run.isEnabled() ? 1f : .72f);
        String action = state.busy ? (state.running ? "停止测试" : "请稍候") : empty ? "选择测试文件" :
                r != null ? "重新测试" : pair ? "开始对比" : "开始还原";
        run.setText(action);
        run.setCompoundDrawablesWithIntrinsicBounds(!empty && !state.busy ? R.drawable.ic_play : 0, 0, 0, 0);
        run.setPadding(dp(18), 0, dp(18), 0);
        dashboard.setClickable(r != null && !state.busy);
        badge.setText(state.busy ? "进行中" : r == null ? "等待测试" :
                (opt.rounds == 1 ? "单次" : opt.rounds + " 轮中位数") + " · 明细 ›");
        if (state.busy) {
            summary.setText(state.status);
        } else if (r == null) {
            summary.setText(empty ? "单选还原，或同时选择同一 APK 的两个压缩包" :
                    pair ? "两种方案依次还原，逐轮比对 APK 内容" : "已选单个文件，可再导入另一格式进行对比");
        } else if (pair) {
            double saved = (state.zstd.bytes - state.sp.bytes) / (double)Benchmark.MIB;
            double diff = Benchmark.Result.ms(r.sp) - Benchmark.Result.ms(r.zstd);
            summary.setText(fmt("内容一致   ·   %s %.2f MiB   ·   %s %.1f ms",
                    saved >= 0 ? "少传" : "多传", Math.abs(saved), diff >= 0 ? "多用" : "少用", Math.abs(diff)));
        } else {
            summary.setText("还原完成    ·    APK  " + size(r.bytes) + "    ·    可导出");
        }
        hint.setText(state.sp != null && state.sp.o4
                ? (opt.stream ? "O4 单流输入，单路解码，按位置写入 APK。" : "O4 文件模式，按组并行解码并定位写入 APK。")
                : "无预热，首轮计时。线程和缓冲仅用于 StorePack。");
    }

    private void details() {
        Benchmark.Result r = state.result;
        if (r == null || state.busy) return;
        StringBuilder s = new StringBuilder("输出 APK  ").append(size(r.bytes)).append("\n");
        if (r.sp != null) {
            boolean single = state.options.stream && state.sp.o4;
            s.append("StorePack  ").append(BuildConfig.VERSION_NAME).append(" · ")
                    .append(single ? "O4 单流到文件" : state.options.stream ? "流式" : "文件").append(" · ")
                    .append(single ? "单路解码" : "最多 " + state.options.threads + " 线程").append(" · ")
                    .append(state.options.budget == 0 ? "自动预算" : state.options.budget + " MiB")
                    .append('\n');
        }
        if (r.zstd != null) s.append("Zstd JNI  ").append(BuildConfig.ZSTD_VERSION).append(" · 单流\n");
        if (state.pair()) {
            double pct = 100.0 * (1 - (double)state.sp.bytes / state.zstd.bytes);
            s.append(fmt("StorePack 相对 Zstd 的下载量变化  %+.2f%%\n", -pct));
        }
        for (int i=0; i<state.options.rounds; i++) {
            s.append("\n第 ").append(i+1).append(" 轮\n");
            String a = r.sp == null ? "" : fmt("StorePack    %.2f ms\n", r.sp[i]/1e6);
            String b = r.zstd == null ? "" : fmt("Zstd JNI      %.2f ms\n", r.zstd[i]/1e6);
            s.append(i%2 == 0 ? a+b : b+a);
        }
        s.append("\n按执行顺序展示。计时包含本地读取、解码和写出，不含文件导入、校验和强制刷盘。没有预热或清理系统缓存。");
        new AlertDialog.Builder(this).setTitle("还原明细").setMessage(s)
                .setPositiveButton("完成", null).show();
    }

    private void pick() {
        if (state.busy) return;
        Intent open = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
                .setType("*/*").putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
        if (Build.VERSION.SDK_INT >= 26) {
            Uri initial = DocumentsContract.buildDocumentUri("com.android.externalstorage.documents",
                    "primary:Download/StorePack");
            open.putExtra(DocumentsContract.EXTRA_INITIAL_URI, initial);
        }
        startActivityForResult(open, OPEN);
    }

    private void export() {
        if (state.result == null || state.busy) return;
        Intent save = new Intent(Intent.ACTION_CREATE_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE)
                .setType("application/vnd.android.package-archive")
                .putExtra(Intent.EXTRA_TITLE, state.result.name);
        startActivityForResult(save, EXPORT);
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (result != RESULT_OK || data == null) return;
        if (request == EXPORT && data.getData() != null) {
            state.export(data.getData());
        } else if (request == OPEN) {
            List<Uri> selected = new ArrayList<>();
            ClipData items = data.getClipData();
            if (items != null) {
                for (int i=0; i<items.getItemCount(); i++) selected.add(items.getItemAt(i).getUri());
            } else if (data.getData() != null) selected.add(data.getData());
            state.load(selected);
        }
    }
}
