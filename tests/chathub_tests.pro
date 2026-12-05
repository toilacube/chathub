QT += core gui quick quickcontrols2 testlib dbus webenginequick waylandcompositor waylandcompositor-private
CONFIG += c++20 testcase link_pkgconfig wayland-scanner
PKGCONFIG += wayland-server
WAYLANDSERVERSOURCES += $$system(pkg-config --variable=pkgdatadir wayland-protocols)/unstable/text-input/text-input-unstable-v1.xml
DEFINES += SRCDIR=\\\"$$PWD\\\"
TARGET = chathub_tests
TEMPLATE = app

INCLUDEPATH += ../src

HEADERS += ../src/googlesignin.h ../src/nativehost.h ../src/services.h ../src/theme.h ../src/textinputv1.h ../src/translator.h ../src/zalotools.h
SOURCES += chathub_tests.cpp ../src/googlesignin.cpp ../src/nativehost.cpp ../src/services.cpp ../src/textinputv1.cpp ../src/theme.cpp ../src/translator.cpp ../src/zalotools.cpp
