package ixtli.android;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.content.Context;
import android.graphics.drawable.Icon;
import android.os.Looper;
import android.os.SystemClock;
import android.service.notification.StatusBarNotification;
import java.lang.reflect.Constructor;

/** Aviso auxiliar que vive mientras el cliente ADB le envía pulsos. */
public final class CameraNotice {
    private static final String SHELL_PACKAGE = "com.android.shell";
    private static final String CHANNEL = "ixtli-camera-use";
    private static final String TAG = "ixtli-camara";
    private static final int ID = 2020;
    private static final long TIMEOUT_MS = 12000;
    private static final long REFRESH_MS = 5000;

    public static void main(String[] args) throws Exception {
        // app_process se ejecuta como el usuario shell y carece de Activity.
        Looper.prepareMainLooper();
        Class<?> activityThread = Class.forName("android.app.ActivityThread");
        Constructor<?> constructor = activityThread.getDeclaredConstructor();
        constructor.setAccessible(true);
        Object thread = constructor.newInstance();
        Context system = (Context) activityThread.getMethod("getSystemContext").invoke(thread);
        Context shell = system.createPackageContext(SHELL_PACKAGE, 0);
        NotificationManager manager = shell.getSystemService(NotificationManager.class);
        manager.createNotificationChannel(new NotificationChannel(
                CHANNEL, "Cámara de Ixtli", NotificationManager.IMPORTANCE_LOW));
        if (!manager.areNotificationsEnabled()) {
            System.exit(1);
        }

        Notification notification = new Notification.Builder(shell, CHANNEL)
                .setSmallIcon(Icon.createWithResource("android", android.R.drawable.ic_menu_camera))
                .setContentTitle("Ixtli está usando la cámara")
                .setContentText("El video del celular se está compartiendo con Windows.")
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setShowWhen(false)
                .setTimeoutAfter(TIMEOUT_MS)
                .build();

        long refreshAt = 0;
        try {
            while (System.in.read() != -1) {
                long now = SystemClock.elapsedRealtime();
                if (now >= refreshAt || !isVisible(manager)) {
                    manager.notifyAsPackage(SHELL_PACKAGE, TAG, ID, notification);
                    refreshAt = now + REFRESH_MS;
                }
            }
        } finally {
            cancelNotice(shell);
        }
        // ActivityThread puede haber iniciado hilos de Android en este proceso auxiliar.
        System.exit(0);
    }

    private static boolean isVisible(NotificationManager manager) {
        for (StatusBarNotification notification : manager.getActiveNotifications()) {
            if (notification.getId() == ID && TAG.equals(notification.getTag())) {
                return true;
            }
        }
        return false;
    }

    private static void cancelNotice(Context shell) {
        try {
            // El Context de app_process conserva android como opPackage. Para retirar
            // este aviso, presenta el paquete del UID que realmente ejecuta ADB.
            Object service = NotificationManager.class.getMethod("getService").invoke(null);
            Object user = Context.class.getMethod("getUserId").invoke(shell);
            Class.forName("android.app.INotificationManager").getMethod("cancelNotificationWithTag",
                    String.class, String.class, String.class, int.class, int.class)
                    .invoke(service, SHELL_PACKAGE, SHELL_PACKAGE, TAG, ID, user);
        } catch (ReflectiveOperationException exception) {
            // Si el fabricante cambia la interfaz, Android retira el aviso por caducidad.
            System.err.println("El aviso de Ixtli se retirará por caducidad: " + exception);
        }
    }
}
