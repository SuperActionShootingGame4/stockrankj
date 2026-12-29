// QtとQMLのメッセージを、通常の出力に加えて記録へ渡す。致命的エラーでも終了前に呼ばれる。
#include <QtCore/QByteArray>
#include <QtCore/QString>
#include <QtCore/qlogging.h>

extern "C" void stockrank_message(int type, const char *text);

static QtMessageHandler previous = nullptr;

static void handle(QtMsgType type, const QMessageLogContext &context, const QString &message)
{
    stockrank_message(type, qFormatLogMessage(type, context, message).toUtf8().constData());
    if (previous)
        previous(type, context, message);
}

extern "C" void stockrank_install_messages()
{
    previous = qInstallMessageHandler(handle);
}
