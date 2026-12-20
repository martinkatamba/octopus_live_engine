*** Settings ***
Documentation     The visualizer's exports: PNG, SVG and PDF (the print sheet), for a
...               blueprint and for a job that failed and rolled back. The picture is
...               the canvas as arranged (orientation, dragged steps), under a header;
...               a job's PDF lists each step's timing. No payloads in either.
Library           Process
Library           RequestsLibrary
Library           Collections
Library           OperatingSystem
Library           String
Library           SeleniumLibrary

Suite Setup       Setup Export Suite
Suite Teardown    Teardown Export Suite

*** Variables ***
${PYTHON}             ${CURDIR}/../../../python/.venv/bin/python
${PORT}               8097
${HOST}               http://127.0.0.1:${PORT}
${DOMAIN}             order_export_service
${VISUALIZER_URL}     ${HOST}/visualizer?domain=${DOMAIN}
${SCREENSHOTS_DIR}    ${CURDIR}/screenshots
${SECRET_NOTE}        note-that-must-not-be-exported-7731

*** Test Cases ***

Scenario 1: A Blueprint Exports As PNG, SVG And PDF
    Open The Visualizer
    Catch Exports

    Click Button    id:exportPngBtn
    Wait Until Keyword Succeeds    15s    0.5s    An Export Was Saved    1
    ${png}=    Execute Javascript    return window.__saved[0];
    Should End With    ${png}[name]    blueprint.png
    Should Be Equal    ${png}[type]    image/png
    Should Be True    ${png}[size] > 2000    PNG too small: ${png}

    Click Button    id:exportSvgBtn
    Wait Until Keyword Succeeds    15s    0.5s    An Export Was Saved    2
    ${svg}=    Execute Javascript    return window.__saved[1];
    Should End With    ${svg}[name]    blueprint.svg
    Should Be Equal    ${svg}[type]    image/svg+xml
    Should Contain    ${svg}[text]    order_export_service
    Should Contain    ${svg}[text]    Blueprint
    Should Contain    ${svg}[text]    reserve_stock
    # The picture is in the graph's own coordinates: no zoom or pan left on it.
    Should Not Contain    ${svg}[text]    x6-graph-svg-viewport" transform=

    Click Button    id:exportPdfBtn
    Wait Until Keyword Succeeds    15s    0.5s    The Sheet Was Printed
    ${sheet}=    Execute Javascript    return window.__printed;
    Should Contain    ${sheet}    order_export_service
    Should Contain    ${sheet}    Blueprint
    Should Not Contain    ${sheet}    Step timings
    ${img}=    Execute Javascript    return document.querySelector('#exportPrintSheet img.export-picture').naturalWidth;
    Should Be True    ${img} > 0    The sheet's picture did not load
    Capture Page Screenshot    ${SCREENSHOTS_DIR}/01_export_blueprint.png

Scenario 2: The Picture Is The Canvas As Arranged
    Open The Visualizer
    ${tall}=    Picture Size
    Click Button    xpath://button[contains(., 'Switch Orientation')]
    Sleep    1s
    ${wide}=    Picture Size
    Should Be True    ${tall}[height] > ${tall}[width]    Top to bottom should be tall: ${tall}
    Should Be True    ${wide}[width] > ${wide}[height]    Left to right should be wide: ${wide}

    # A step dragged far to the right widens the picture, whatever the zoom.
    Execute Javascript    graph.zoom(1.5); const n = graph.getNodes().find(n => (n.getData() || {}).step_id === 'charge_card'); n.translate(0, 900);
    ${dragged}=    Picture Size
    Should Be True    ${dragged}[height] > ${wide}[height] + 600    The dragged step isn't where it was dragged: ${dragged}

Scenario 3: A Job That Rolled Back Exports Its Header And Timings
    ${job_id}=    Place A Declined Order
    Open The Visualizer
    Input Text    id:jobIdInput    ${job_id}
    Click Button    id:lookupBtn
    Wait Until Element Is Visible    id:executionBanner    15s
    Wait Until Element Contains    id:executionSummaryText    ROLLED_BACK    15s
    Catch Exports

    Click Button    id:exportSvgBtn
    Wait Until Keyword Succeeds    15s    0.5s    An Export Was Saved    1
    ${svg}=    Execute Javascript    return window.__saved[0];
    Should End With    ${svg}[name]    ${job_id}.svg
    Should Contain    ${svg}[text]    Job ${job_id}
    Should Contain    ${svg}[text]    ROLLED_BACK
    Should Contain    ${svg}[text]    HTTP
    Should Not Contain    ${svg}[text]    ${SECRET_NOTE}

    Click Button    id:exportPngBtn
    Wait Until Keyword Succeeds    15s    0.5s    An Export Was Saved    2
    ${png}=    Execute Javascript    return window.__saved[1];
    Should End With    ${png}[name]    ${job_id}.png
    Should Be True    ${png}[size] > 2000    PNG too small: ${png}

    Click Button    id:exportPdfBtn
    Wait Until Keyword Succeeds    15s    0.5s    The Sheet Was Printed
    ${sheet}=    Execute Javascript    return window.__printed;
    Should Contain    ${sheet}    Job ${job_id}
    Should Contain    ${sheet}    ROLLED_BACK
    Should Contain    ${sheet}    Step timings
    Should Contain    ${sheet}    reserve_stock
    Should Contain    ${sheet}    charge_card
    Should Contain    ${sheet}    ms
    Should Not Contain    ${sheet}    ${SECRET_NOTE}
    ${order}=    Execute Javascript    return Array.from(document.querySelectorAll('#exportPrintSheet table.export-timings tbody tr td:nth-child(2)')).map(td => td.innerText);
    Should Be Equal    ${order}[0]    reserve_stock
    Should Be Equal    ${order}[1]    charge_card
    Capture Page Screenshot    ${SCREENSHOTS_DIR}/02_export_rolled_back_job.png


*** Keywords ***

Setup Export Suite
    Create Directory    ${SCREENSHOTS_DIR}
    ${handle}=    Start Process    ${PYTHON}    server.py    --port    ${PORT}    cwd=${CURDIR}    env:PYTHONPATH=${CURDIR}/../../../python/src:${CURDIR}
    Set Suite Variable    ${SERVER_HANDLE}    ${handle}
    Wait Until Keyword Succeeds    20s    1s    Check Server Health
    Create Session    orders    ${HOST}    disable_warnings=1
    Open Headless Browser

Teardown Export Suite
    Close All Browsers
    Delete All Sessions
    Terminate Process    ${SERVER_HANDLE}    kill=True

Check Server Health
    ${resp}=    GET    ${HOST}/health
    Status Should Be    200    ${resp}

Open Headless Browser
    ${chrome_options}=    Evaluate    sys.modules['selenium.webdriver'].ChromeOptions()    sys, selenium.webdriver
    Call Method    ${chrome_options}    add_argument    --headless
    Call Method    ${chrome_options}    add_argument    --no-sandbox
    Call Method    ${chrome_options}    add_argument    --disable-dev-shm-usage
    Call Method    ${chrome_options}    add_argument    --window-size\=1600,1000
    Call Method    ${chrome_options}    add_argument    --disable-gpu
    Create Webdriver    Chrome    options=${chrome_options}
    Set Selenium Implicit Wait    5s

Open The Visualizer
    Go To    ${VISUALIZER_URL}
    Wait Until Page Contains Element    id:graph-container    15s
    Wait Until Keyword Succeeds    15s    1s    Graph Nodes Are Rendered

Graph Nodes Are Rendered
    ${count}=    Execute Javascript    return (window.graph && window.graph.getNodes) ? window.graph.getNodes().length : 0;
    Should Be True    ${count} > 0    Graph nodes not loaded yet

# Keep what the export buttons save or print, instead of downloading or
# opening the print dialog.
Catch Exports
    Execute Javascript
    ...    window.__saved = []; window.__printed = null;
    ...    octopusExport.save = (blob, name) => { const item = { name: name, type: blob.type, size: blob.size, text: '' }; window.__saved.push(item); if (blob.type === 'image/svg+xml') blob.text().then(t => { item.text = t; }); };
    ...    octopusExport.print = () => { window.__printed = document.getElementById('exportPrintSheet').innerText; };

An Export Was Saved
    [Arguments]    ${count}
    ${n}=    Execute Javascript    return window.__saved.filter(s => s.type !== 'image/svg+xml' || s.text).length;
    Should Be True    ${n} >= ${count}

The Sheet Was Printed
    ${printed}=    Execute Javascript    return window.__printed;
    Should Not Be Equal    ${printed}    ${None}

Picture Size
    ${size}=    Execute Async Javascript
    ...    const done = arguments[arguments.length - 1];
    ...    octopusExport.picture().then(p => done({ width: p.width, height: p.height }), e => done({ error: String(e) }));
    RETURN    ${size}

Place A Declined Order
    ${job_id}=    Evaluate    'tx-export-declined-' + str(int(time.time() * 1000))    modules=time
    ${payload}=    Create Dictionary    card=declined    note=${SECRET_NOTE}
    ${headers}=    Create Dictionary    X-Job-ID=${job_id}    Content-Type=application/json
    ${resp}=    POST On Session    orders    url=/api/v1/orders    json=${payload}    headers=${headers}    expected_status=any
    Should Be True    ${resp.status_code} >= 400    A declined card should fail: ${resp.status_code} ${resp.text}
    RETURN    ${job_id}
