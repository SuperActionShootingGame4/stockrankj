#include <QGuiApplication>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QProcess>
#include <QTimer>
#include <QSettings>
#include <QUrl>
class Bridge : public QObject {
    Q_OBJECT
    QProcess child;
public:
    Bridge() {
        connect(&child, &QProcess::finished, this, [this](int, QProcess::ExitStatus status) {
            auto out = child.readAllStandardOutput().trimmed();
            if (status == QProcess::CrashExit || out.isEmpty())
                emit reply(R"({"status":"failed","message":"処理中止"})");
            else emit reply(QString::fromUtf8(out.mid(out.lastIndexOf('\n') + 1)));
        });
        connect(&child, &QProcess::errorOccurred, this, [this](QProcess::ProcessError error) {
            if (error == QProcess::FailedToStart)
                emit reply(R"({"status":"failed","message":"stockrank が見つかりません"})");
        });
    }
    Q_INVOKABLE void run(const QStringList &args) {
        child.start(QCoreApplication::applicationDirPath()+"/stockrank",args);
    }
    Q_INVOKABLE void stop() { child.terminate(); }
    Q_INVOKABLE QString local(const QUrl &url) { return url.toLocalFile(); }
    Q_INVOKABLE QString stars() { return QSettings().value("favorites","[]").toString(); }
    Q_INVOKABLE void saveStars(QString json) { QSettings().setValue("favorites",json); }
signals:
    void reply(QString output);
};
extern "C" int launch(int argc, char **argv, const char *qml) {
    QGuiApplication app(argc,argv);
    app.setOrganizationName("stockrank");
    app.setApplicationName("Stock Rank");
    Bridge bridge;
    QQmlApplicationEngine engine;
    engine.rootContext()->setContextProperty("backend",&bridge);
    engine.loadData(qml);
    if (engine.rootObjects().isEmpty()) return 2;
    if (app.arguments().contains("--smoke")) QTimer::singleShot(1800,&app,&QGuiApplication::quit);
    return app.exec();
}
#include "bridge.moc"
